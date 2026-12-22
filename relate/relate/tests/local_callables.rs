//! Local callables: `DEFINE PROCEDURE`/`DEFINE FUNCTION` behind
//! the ADR-0371 `local-callables` preview gate. The corpus and every
//! example below are authored locally for this suite, and every
//! expected table was recomputed by running these fixtures through
//! this engine.

#[path = "local_callables/call_sites.rs"]
mod call_sites;
mod common;
#[path = "local_callables/inline_functions.rs"]
mod inline_functions;
#[path = "local_callables/parameter_types.rs"]
mod parameter_types;

use relate::Value;

/// The local-callables preview gate is process-level (ADR-0371:
/// `Database::open` resolves `RELATE_PREVIEW` once), and an
/// integration-test crate is its own process -- set it before any store
/// opens and keep every test in this crate behind the gate.
fn gated_connection() -> relate::Connection {
    std::env::set_var("RELATE_PREVIEW", "local-callables");
    common::fixtures::connection()
}

/// The cast fixture: the film "Harbour Lights" with Ines, Jules, Kai
/// and Marta in it.
fn film_store() -> relate::Connection {
    let mut c = gated_connection();
    c.query(
        "CREATE (f:Film {name: \"Harbour Lights\"}) \
         UNWIND [\"Ines\", \"Jules\", \"Kai\", \"Marta\"] AS member \
         CREATE (a:Actor {name: member})-[:IN]->(f)",
    )
    .unwrap();
    c
}

/// The one column of a one-column result, as strings.
fn strings(result: &relate::QueryResult) -> Vec<String> {
    result
        .rows
        .iter()
        .map(|row| match &row[0] {
            Value::String(s) => s.to_string(),
            other => panic!("expected a string, got {other:?}"),
        })
        .collect()
}

#[test]
fn local_procedure_creates_per_row() {
    // A per-row procedure call: the film, all four cast members, in
    // order.
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE PROCEDURE createCastMember(name) { \
               CREATE (a:Actor {name: name}) \
               RETURN a AS castMember \
             } \
             CREATE (f:Film {name: \"Harbour Lights\"}) \
             UNWIND [\"Ines\", \"Jules\", \"Kai\", \"Marta\"] AS castMemberName \
             CALL createCastMember(castMemberName) YIELD castMember \
             CREATE (castMember)-[:IN]->(f) \
             RETURN f.name AS film, castMember.name AS member",
        )
        .unwrap();
    let rows: Vec<String> = result
        .rows
        .iter()
        .map(|row| format!("{}/{}", show(&row[0]), show(&row[1])))
        .collect();
    assert_eq!(
        rows,
        vec![
            "Harbour Lights/Ines",
            "Harbour Lights/Jules",
            "Harbour Lights/Kai",
            "Harbour Lights/Marta",
        ]
    );
}

/// The int-column extractor (the `show` family: one canonical
/// per-shape extractor, not one per test).
fn ints(result: &relate::QueryResult) -> Vec<i64> {
    result
        .rows
        .iter()
        .map(|row| match &row[0] {
            Value::Int(n) => *n,
            other => panic!("expected an int, got {other:?}"),
        })
        .collect()
}

fn show(value: &Value) -> String {
    match value {
        Value::String(s) => s.to_string(),
        other => panic!("expected a string, got {other:?}"),
    }
}

/// The (int, bool) row pair (columns 0 and 1), as tuples.
fn int_bool_pairs(result: &relate::QueryResult) -> Vec<(i64, bool)> {
    result
        .rows
        .iter()
        .map(|row| match (&row[0], &row[1]) {
            (Value::Int(x), Value::Bool(b)) => (*x, *b),
            other => panic!("expected (int, bool), got {other:?}"),
        })
        .collect()
}

/// The (bool, bool) row pair (columns 1 and 2), as tuples.
fn bool_bool_pairs(result: &relate::QueryResult) -> Vec<(bool, bool)> {
    result
        .rows
        .iter()
        .map(|row| match (&row[1], &row[2]) {
            (Value::Bool(a), Value::Bool(b)) => (*a, *b),
            other => panic!("expected (bool, bool), got {other:?}"),
        })
        .collect()
}

#[test]
fn typed_signatures_accept_the_bare_type_form() {
    // The field-signature grammar makes the `::`/TYPED marker
    // optional: the canonical output spelling `:: (count INTEGER)` and
    // a bare input `(film STRING)` must parse exactly like the marked
    // forms.
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE PROCEDURE getCastSize(film STRING) \
               :: (count INTEGER) { \
                 MATCH (f:Film {name: film})<-[:IN]-(m) \
                 RETURN count(m) AS count \
               } \
               CREATE (:Film {name: 'Tidewater'})<-[:IN]-(:Actor {name: 'Ruth'}) \
               CALL getCastSize('Tidewater') YIELD count \
               RETURN count",
        )
        .unwrap();
    assert_eq!(ints(&result), vec![1]);
}

#[test]
fn union_arms_yield_their_own_items_not_the_head_arm_stamp() {
    // Rust round 7: the yield mapping used to stamp the head arm's RETURN
    // items onto every UNION arm (`RETURN 1 AS a UNION RETURN 2 AS a`
    // yielded `1, 1`); each arm now contributes its own expressions.
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE PROCEDURE both() :: (a INTEGER) { \
                 RETURN 1 AS a UNION RETURN 2 AS a \
             } \
             CALL both() YIELD a \
             RETURN a",
        )
        .unwrap();
    assert_eq!(ints(&result), vec![1, 2]);
}

#[test]
fn union_arms_with_diverging_column_names_fail_with_a_typed_error() {
    // Rust round 8 / stellar F-7-1: the per-arm yield selection would
    // panic on arms whose terminal RETURN names diverge from the head
    // arm's (the engine-level UNION column check runs after this
    // rewrite); the define-time twin rejects them with the UNION error.
    let mut c = gated_connection();
    let err = c
        .query(
            "DEFINE PROCEDURE p() :: (a INTEGER) { \
                 RETURN 1 AS a UNION RETURN 2 AS b \
             } \
             CALL p() YIELD a \
             RETURN a",
        )
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("all UNION branches must have the same column names"),
        "expected the UNION column error, got: {err}"
    );
}

#[test]
fn an_implicit_args_call_wall_is_rejected_before_any_clone() {
    // Security round 11: a wall of `CALL p` sites (implicit args, a
    // >=1-param procedure) must not accumulate un-budgeted body clones. The
    // in-query implicit form is a call-site error (the parentheses are
    // mandatory), judged on the written call before the lookup clones a
    // body, so the wall is refused at its first site instead of expanding.
    let mut wall = String::from("DEFINE PROCEDURE p(x) :: (v INTEGER) { RETURN x AS v } ");
    for _ in 0..40_000 {
        wall.push_str("CALL p YIELD v WITH v AS keep ");
    }
    wall.push_str("RETURN 1");
    let mut c = gated_connection();
    let err = c.query(&wall).unwrap_err().to_string();
    assert!(err.contains("missing parentheses"), "{err}");
}

#[test]
fn wide_definition_body_hits_the_expansion_budget() {
    // Security: each rewritten call site deep-clones its definition's
    // body, so a chained-definition bomb compounds exponentially. The
    // per-compilation-unit budget turns it into a typed error instead
    // of an OOM (the preview-gated store still serves untrusted
    // queries).
    // A wide single body (no chaining -- the runtime evaluation cost of
    // chained definitions is bounded by the executor's per-statement
    // nested-evaluation budget, ADR-0395, which closed LABS-416): a
    // 60 001-element list literal (~120k AST nodes, depth 2 -- the
    // ADR-0079 depth guard stays out of the way) called twice clones
    // past the node budget. The chained shape itself lives in the
    // sibling test below.
    let wide = format!("[1{}]", ", 1".repeat(60_000));
    let bomb = format!(
        "DEFINE FUNCTION wide() = {wide} \
         RETURN wide() + wide() AS v"
    );
    let mut c = gated_connection();
    let err = c.query(&bomb).unwrap_err().to_string();
    assert!(
        err.contains("expansion exceeds"),
        "expected the expansion-budget error, got: {err}"
    );
}

#[test]
fn simple_function_matches_its_table() {
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE FUNCTION isFiver(num) = \
               CASE WHEN num % 5 = 0 THEN true ELSE false END \
             UNWIND range(1,6) AS x \
             RETURN x, isFiver(x) AS isFiver",
        )
        .unwrap();
    assert_eq!(
        int_bool_pairs(&result),
        vec![
            (1, false),
            (2, false),
            (3, false),
            (4, false),
            (5, true),
            (6, false),
        ]
    );
}

#[test]
fn optional_parameters_default_per_declaration() {
    // An optional parameter with a default, including the
    // overridden-modulus call: one evaluation per argument and
    // invocation.
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE FUNCTION isFiver(num, modulus = 5) = \
               CASE WHEN num % modulus = 0 THEN true ELSE false END \
             UNWIND range(1,6) AS x \
             RETURN x, isFiver(x) AS byFive, isFiver(x, 3) AS byThree",
        )
        .unwrap();
    assert_eq!(
        bool_bool_pairs(&result),
        vec![
            (false, false),
            (false, false),
            (false, true),
            (false, false),
            (true, false),
            (false, true),
        ]
    );
}

#[test]
fn query_body_function_nulls_on_zero_rows() {
    // Scalar-subquery semantics: zero rows -> null, matched rows -> the
    // first row's value.
    let mut c = film_store();
    let result = c
        .query(
            "DEFINE FUNCTION getFilmTitle(name) { \
               OPTIONAL MATCH (a:Actor {name: name})-[:IN]->(f:Film) \
               RETURN f.name LIMIT 1 \
             } \
             UNWIND [\"Petra\", \"Marta\", \"Jules\", \"Noor\"] AS name \
             RETURN name, getFilmTitle(name) AS film",
        )
        .unwrap();
    let rows: Vec<(String, Option<String>)> = result
        .rows
        .iter()
        .map(|row| match (&row[0], &row[1]) {
            (Value::String(name), Value::Null) => (name.to_string(), None),
            (Value::String(name), Value::String(band)) => {
                (name.to_string(), Some(band.to_string()))
            }
            other => panic!("expected (string, string|null), got {other:?}"),
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Petra".into(), None),
            ("Marta".into(), Some("Harbour Lights".into())),
            ("Jules".into(), Some("Harbour Lights".into())),
            ("Noor".into(), None),
        ]
    );
}

#[test]
fn query_body_function_aggregates() {
    // An aggregating query body (4 cast members of Harbour Lights).
    let mut c = film_store();
    let result = c
        .query(
            "DEFINE FUNCTION getCastSize(film) { \
                MATCH (a:Actor)-[:IN]->(f:Film {name: film}) \
                RETURN count(a) \
              } \
              RETURN getCastSize(\"Harbour Lights\") AS num",
        )
        .unwrap();
    let rows: Vec<i64> = result
        .rows
        .iter()
        .map(|row| match row[0] {
            Value::Int(i) => i,
            ref other => panic!("expected an integer, got {other:?}"),
        })
        .collect();
    assert_eq!(rows, vec![4]);
}

#[test]
fn functions_invoke_each_other_and_nest() {
    // Composed functions (both the flat and the nested-definition
    // spellings produce the same table).
    let expected = vec![
        (-7, true),
        (-20, false),
        (0, true),
        (5, true),
        (321, true),
        (400, true),
        (999999, false),
    ];
    for query in [
        "DEFINE FUNCTION digitCount(num) = \
           CASE WHEN num = 0 THEN 1 \
                ELSE toInteger(ceil(log10(abs(num)+1))) END \
         DEFINE FUNCTION isOdd(num) = \
           CASE WHEN num % 2 = 1 THEN true ELSE false END \
         DEFINE FUNCTION hasOddDigitCount(num) = isOdd(digitCount(num)) \
         UNWIND [-7, -20, 0, 5, 321, 400, 999999] AS x \
         RETURN x, hasOddDigitCount(x) AS e",
        "DEFINE FUNCTION hasOddDigitCount(num) { \
           DEFINE FUNCTION digitCount(num) = \
             CASE WHEN num = 0 THEN 1 \
                  ELSE toInteger(ceil(log10(abs(num)+1))) END \
           DEFINE FUNCTION isOdd(num) = \
             CASE WHEN num % 2 = 1 THEN true ELSE false END \
           RETURN isOdd(digitCount(num)) LIMIT 1 \
         } \
         UNWIND [-7, -20, 0, 5, 321, 400, 999999] AS x \
         RETURN x, hasOddDigitCount(x) AS e",
    ] {
        let mut c = gated_connection();
        let result = c.query(query).unwrap();
        assert_eq!(int_bool_pairs(&result), expected);
    }
}

fn assert_evaluated_once(result: &relate::QueryResult) {
    let Value::String(str) = &result.rows[0][0] else {
        panic!("expected a string");
    };
    let (left, right) = str.split_once(" ~ ").expect("the equation separator");
    assert_eq!(left, right, "the argument must be evaluated exactly once");
}

#[test]
fn call_by_value_evaluates_arguments_once() {
    // The call-by-value pin: the argument is evaluated once, so the
    // equation holds.
    let mut c = gated_connection();
    let result = c
        .query("DEFINE FUNCTION bar(a) = a + \" ~ \" + a RETURN bar(rand()) AS str")
        .unwrap();
    assert_evaluated_once(&result);
}

#[test]
fn procedure_call_by_value_evaluates_arguments_once() {
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE PROCEDURE bar(a) { RETURN a + \" ~ \" + a AS str } \
             CALL bar(rand()) YIELD str RETURN str",
        )
        .unwrap();
    assert_evaluated_once(&result);
}

#[test]
fn procedures_call_procedures() {
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE PROCEDURE inner(x) { RETURN x * 3 AS d } \
             DEFINE PROCEDURE outer(x) { CALL inner(x) YIELD d RETURN d AS r } \
             CALL outer(14) YIELD r RETURN r",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 1);
    assert_eq!(result.rows[0][0], Value::Int(42));
}

#[test]
fn void_procedure_needs_no_yield() {
    let mut c = gated_connection();
    c.query(
        "DEFINE PROCEDURE addNode(name) { CREATE (p:P {name: name}) FINISH } \
         CALL addNode(\"w\") RETURN count { (p:P) } AS c",
    )
    .unwrap();
    let result = c.query("MATCH (p:P) RETURN p.name AS n").unwrap();
    assert_eq!(strings(&result), vec!["w".to_string()]);
}

#[test]
fn a_procedure_declared_void_is_a_unit_procedure() {
    let mut c = gated_connection();
    // `:: VOID` declares the same no-output procedure as omitting the list.
    let r = c
        .query("DEFINE PROCEDURE noop(i :: INTEGER) :: VOID { FINISH } CALL noop(1)")
        .unwrap();
    assert!(r.rows.is_empty());
    let r = c
        .query(
            "DEFINE PROCEDURE noop(i :: INTEGER) :: VOID { FINISH } \
             UNWIND [1, 2, 3] AS i CALL noop(i) RETURN count(*) AS n",
        )
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(3)]]);
    // A void procedure has no column to yield.
    let err = c
        .query("DEFINE PROCEDURE noop() :: VOID { FINISH } CALL noop() YIELD x RETURN x")
        .unwrap_err();
    assert!(
        err.to_string().contains("naming results implicitly"),
        "{err}"
    );
}

#[test]
fn procedure_and_function_definitions_inside_a_subquery() {
    // An evens/odds split driven by a local function and a local
    // procedure defined inside the scoped CALL body.
    let mut c = gated_connection();
    let result = c
        .query(
            "CREATE (a:Person {name: \"Odile\"}), (b:Person {name: \"Mira\"}) \
             WITH a, b \
             CALL (a, b) { \
               DEFINE FUNCTION isOdd(num) = \
                 CASE WHEN num % 2 = 1 THEN true ELSE false END \
               DEFINE PROCEDURE tag(n, t) { CREATE (p:Tag {name: n.name + t}) FINISH } \
               UNWIND [3, 8] AS i \
             CALL (i, a, b) { \
               WHEN isOdd(i) THEN { CALL tag(b, \"-odd\") RETURN \"odd\" AS arm } \
               ELSE { CALL tag(a, \"-even\") RETURN \"even\" AS arm } \
             } \
             RETURN arm } \
             RETURN arm",
        )
        .unwrap();
    assert_eq!(
        strings(&result),
        vec!["odd".to_string(), "even".to_string()]
    );
}

#[test]
fn definitions_do_not_escape_their_block() {
    // A definition inside one NEXT stage / UNION arm is invisible
    // outside it; the call falls through to the engine's
    // unknown-procedure error.
    let mut c = gated_connection();
    let error = c
        .query(
            "{ DEFINE PROCEDURE foo() { RETURN 1 AS a } CALL foo() YIELD a RETURN a } \
             NEXT CALL foo() YIELD a AS b RETURN b",
        )
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("ProcedureNotFound") || error.contains("not found"),
        "{error}"
    );
}

#[test]
fn no_recursion() {
    let mut c = gated_connection();
    let error = c
        .query("DEFINE FUNCTION f() { RETURN f() AS x LIMIT 1 } RETURN f()")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("recursive calls and calls of parent definitions"),
        "{error}"
    );
}

#[test]
fn use_inside_bodies_is_rejected() {
    let mut c = gated_connection();
    let error = c
        .query("DEFINE PROCEDURE p() { USE neo4j RETURN 1 AS a } CALL p() YIELD a RETURN a")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("USE clause is not supported in local procedure definitions."),
        "{error}"
    );
}

#[test]
fn in_transactions_combination_is_rejected() {
    let mut c = gated_connection();
    let error = c
        .query("DEFINE FUNCTION f() = 1 CALL { RETURN 1 AS a } IN TRANSACTIONS RETURN f()")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "'CALL { ... } IN TRANSACTIONS' is not supported in combination with 'DEFINE'."
        ),
        "{error}"
    );
}

#[test]
fn local_callable_shadows_the_built_in_name() {
    // SHADOW-BUILT-IN-CALLABLE-PER-COMPILATION-UNIT: inside the unit, the
    // local definition wins.
    let mut c = gated_connection();
    let result = c
        .query("DEFINE FUNCTION abs(x) = x * -2 UNWIND [2, 3] AS n RETURN abs(n) AS a")
        .unwrap();
    assert_eq!(ints(&result), vec![-4, -6]);
}

const CONDITIONAL_PROCEDURE: &str = "DEFINE PROCEDURE pick() { \
       WHEN true THEN { RETURN 1 AS a } ELSE { RETURN 2 AS a } \
     } ";

#[test]
fn conditional_procedure_body_yield_is_rejected() {
    // A conditional body has no single export set to YIELD from: the
    // call fails closed with the conditional-specific error, not the
    // misleading "must end in a RETURN clause" one.
    let mut c = gated_connection();
    let error = c
        .query(&format!(
            "{CONDITIONAL_PROCEDURE}CALL pick() YIELD a RETURN a"
        ))
        .unwrap_err()
        .to_string();
    assert!(error.contains("conditional (WHEN/ELSE) body"), "{error}");
}

#[test]
fn conditional_procedure_body_bare_call_is_rejected() {
    // A bare call used to drop every arm's rows silently.
    let mut c = gated_connection();
    let error = c
        .query(&format!("{CONDITIONAL_PROCEDURE}CALL pick() RETURN 1 AS x"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("conditional (WHEN/ELSE) body"), "{error}");
}

#[test]
fn unit_output_conditional_procedure_body_stays_callable() {
    // No arm returns columns, so there is nothing to YIELD or drop.
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE PROCEDURE mark() { \
               WHEN true THEN { CREATE (:Mark {k: 1}) FINISH } \
               ELSE { CREATE (:Mark {k: 2}) FINISH } \
             } \
             CALL mark() \
             MATCH (m:Mark) RETURN m.k AS k",
        )
        .unwrap();
    assert_eq!(ints(&result), vec![1]);
}

/// ADR-0699 precedence, end to end behind the gate: a user `DEFINE` of a
/// compat-callables name wins over the table entry — the user's body runs
/// (a different label than the table's `SET nodes:$(labels)` would set),
/// and the resolver's unit-wide name registry never sees the injected
/// duplicate.
#[test]
fn a_user_define_of_a_compat_callable_name_wins() {
    let mut c = gated_connection();
    c.query("CREATE (n:Base)").unwrap();
    let result = c
        .query(
            "DEFINE PROCEDURE apoc.create.addLabels(nodes, labels) { \
               SET nodes:UserDefined \
               RETURN nodes AS node \
             } \
             MATCH (n:Base) \
             CALL apoc.create.addLabels(n, ['IgnoredByUserBody']) YIELD node \
             RETURN labels(node) AS l",
        )
        .unwrap();
    let labels = common::ontology::string_list(&result.rows[0][0]);
    assert_eq!(labels, vec!["Base", "UserDefined"]);
}

/// Kind scoping, end to end behind the gate (ADR-0699 + ADR-0382): a user
/// `DEFINE FUNCTION` carrying a compat procedure's name never suppresses
/// the procedure's injection — the call answers the injected Cypher body,
/// and the void shadow case the kind-agnostic mask once allowed (a bare
/// CALL resolving as a silent no-op) cannot occur.
#[test]
fn a_user_function_of_a_compat_procedure_name_does_not_shadow_the_procedure() {
    let mut c = gated_connection();
    c.query("CREATE (n:Base)").unwrap();
    let result = c
        .query(
            "DEFINE FUNCTION apoc.create.addLabels(nodes, labels) = labels \
             MATCH (n:Base) WITH n, [\"UserFn\"] AS ls \
             CALL apoc.create.addLabels(n, ls) YIELD node \
             RETURN labels(node) AS l",
        )
        .unwrap();
    let labels = common::ontology::string_list(&result.rows[0][0]);
    assert_eq!(
        labels.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["Base", "UserFn"]
    );
}

#[test]
fn a_procedure_call_ending_a_subquery_body_leaks_no_yielded_name() {
    let mut c = gated_connection();
    let def = "DEFINE PROCEDURE y(i :: INTEGER) :: (out :: INTEGER) { RETURN i * 10 AS out } ";
    // Sibling unit subqueries may yield the same name.
    let r = c
        .query(&format!(
            "{def}CALL {{ CALL y(1) YIELD out }} CALL {{ CALL y(2) YIELD out }} RETURN 1 AS done"
        ))
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    // The yielded name does not collide with, or replace, an outer variable.
    let r = c
        .query(&format!(
            "{def}WITH 1 AS out CALL {{ CALL y(1) YIELD out }} RETURN out"
        ))
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    // A unit subquery does not multiply the outer rows.
    let r = c
        .query(&format!(
            "{def}UNWIND [1, 2, 3] AS i CALL (i) {{ CALL y(i) YIELD out }} RETURN count(*) AS n"
        ))
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(3)]]);
    // A call that is not last still yields into its body.
    let r = c
        .query(&format!(
            "{def}CALL {{ CALL y(1) YIELD out RETURN out AS v }} RETURN v"
        ))
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(10)]]);
}

#[test]
fn a_call_continuing_into_a_next_stage_is_not_a_body_tail() {
    let mut c = gated_connection();
    let def = "DEFINE PROCEDURE y(i :: INTEGER) :: (out :: INTEGER) { RETURN i * 10 AS out } ";
    // Only the call ending the body is a unit tail; a stage feeding a NEXT
    // is a query part and refuses a concluding yielded call, as for a
    // registered procedure.
    let err = c
        .query(&format!(
            "{def}CALL {{ CALL y(1) YIELD out NEXT RETURN out AS v }} RETURN v"
        ))
        .unwrap_err();
    assert!(
        err.to_string().contains("cannot conclude with CALL"),
        "{err}"
    );
}
