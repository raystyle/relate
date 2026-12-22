//! The local-callables resolver's front-end tests.

use super::*;
use crate::parse_and_lower;

#[test]
fn statement_uses_local_callables_cleanly() {
    let stmt = relate_parser::parse("MATCH (n) RETURN n").unwrap();
    assert!(!statement_uses_local_callables(&stmt).unwrap());
}

fn err(query: &str) -> String {
    parse_and_lower(query).unwrap_err().to_string()
}

#[test]
fn simple_function_invocation_rewrites_and_lowers() {
    parse_and_lower(
        "DEFINE FUNCTION isEven(num) = CASE WHEN num % 2 = 0 THEN true ELSE false END \
         UNWIND range(1,4) AS x RETURN x, isEven(x) AS isEven",
    )
    .unwrap();
}

#[test]
fn namespaced_procedure_call_rewrites_and_lowers() {
    parse_and_lower(
        "DEFINE PROCEDURE foo.bar() { RETURN 123 AS abc } \
         CALL foo.bar() YIELD abc RETURN abc",
    )
    .unwrap();
}

#[test]
fn duplicate_names_across_the_unit_are_rejected() {
    let error = err("DEFINE PROCEDURE foo() { RETURN 1 AS a } \
         DEFINE PROCEDURE foo() { RETURN 2 AS a } \
         CALL foo() YIELD a RETURN a");
    assert!(
        error.contains("Local callable foo() is already defined."),
        "{error}"
    );
}

#[test]
fn recursion_and_parent_calls_are_rejected() {
    let error = err("DEFINE FUNCTION foo() { RETURN foo() AS x LIMIT 1 } RETURN foo()");
    assert!(
        error.contains("recursive calls and calls of parent definitions"),
        "{error}"
    );
    let error = err(
        "DEFINE PROCEDURE foo() { DEFINE PROCEDURE bar() { CALL foo() YIELD a \
         RETURN a AS b } RETURN 1 AS a } CALL foo() YIELD a RETURN a",
    );
    assert!(
        error.contains("recursive calls and calls of parent definitions"),
        "{error}"
    );
}

#[test]
fn definitions_do_not_escape_their_block() {
    // A definition inside a braced body is invisible after the braces:
    // the NEXT stage's call falls through to the engine's own
    // named-procedure path (the unknown-procedure error fires at
    // execution, pinned by the integration tests) instead of the
    // local rewrite -- the first stage, inside the braces, rewrites.
    parse_and_lower(
        "{ DEFINE PROCEDURE foo() { RETURN 1 AS a } CALL foo() YIELD a RETURN a } \
         NEXT CALL foo() YIELD a RETURN a",
    )
    .unwrap();
}

#[test]
fn use_inside_bodies_is_rejected() {
    let error =
        err("DEFINE PROCEDURE foo() { USE neo4j RETURN 1 AS a } CALL foo() YIELD a RETURN a");
    assert!(
        error.contains("USE clause is not supported in local procedure definitions."),
        "{error}"
    );
    let error = err("DEFINE FUNCTION f() { USE neo4j MATCH (n) RETURN n.name LIMIT 1 } RETURN f()");
    assert!(
        error.contains("USE clause is not supported in local function definitions."),
        "{error}"
    );
}

#[test]
fn in_transactions_combination_is_rejected() {
    let error = err("DEFINE FUNCTION f() = 1 CALL { RETURN 1 AS a } IN TRANSACTIONS RETURN f()");
    assert!(
        error.contains(
            "'CALL { ... } IN TRANSACTIONS' is not supported in combination with 'DEFINE'."
        ),
        "{error}"
    );
}

#[test]
fn non_scalar_function_bodies_are_rejected() {
    let error = err("DEFINE FUNCTION f() { RETURN 1 AS a, 2 AS b } RETURN f()");
    assert!(
        error.contains("More than one projection item in the query function definition body"),
        "{error}"
    );
    let error = err("DEFINE FUNCTION f() { MATCH (n) RETURN n.name } RETURN f()");
    assert!(
        error.contains("No LIMIT 1 or total aggregation in the query function definition body"),
        "{error}"
    );
    // A body with no RETURN at all names its own shape.
    let error = err("DEFINE FUNCTION f() { MATCH (n:Person) } RETURN f()");
    assert!(
        error.contains("No RETURN clause in the query function definition body"),
        "{error}"
    );
    // `RETURN *` is its own rejection shape, not the multi-item one.
    let error = err("DEFINE FUNCTION f() { MATCH (n:Person) RETURN * } RETURN f()");
    assert!(
        error.contains("A star projection in the query function definition body"),
        "{error}"
    );
    // LIMIT 1 and aggregation bodies are the two scalar shapes.
    parse_and_lower("DEFINE FUNCTION f() { MATCH (n:Person) RETURN n.name LIMIT 1 } RETURN f()")
        .unwrap();
    parse_and_lower("DEFINE FUNCTION f() { MATCH (n:Person) RETURN count(n) } RETURN f()").unwrap();
    // `count(*)` is the CountStar node, not a function call -- the
    // canonical aggregate predicate accepts it without a LIMIT.
    parse_and_lower("DEFINE FUNCTION f() { MATCH (n:Person) RETURN count(*) } RETURN f()").unwrap();
}

#[test]
fn union_function_bodies_are_rejected() {
    // A UNION body never guarantees a single row, per-arm scalar shapes
    // notwithstanding.
    let error = err(
        "DEFINE FUNCTION f() { RETURN 1 AS a LIMIT 1 UNION RETURN 2 AS a LIMIT 1 } \
         RETURN f()",
    );
    assert!(
        error.contains("UNION over LIMIT 1s does not guarantee a single row result"),
        "{error}"
    );
    let error = err(
        "DEFINE FUNCTION f() { MATCH (n) RETURN count(n) AS a UNION ALL MATCH (n) \
         RETURN sum(n.x) AS a } RETURN f()",
    );
    assert!(
        error.contains("UNION over total aggregations does not guarantee a single row result"),
        "{error}"
    );
    // A non-scalar arm or a mix of scalar shapes takes the generic
    // reason.
    let error = err(
        "DEFINE FUNCTION f() { MATCH (n) RETURN n.name, n.age UNION MATCH (n) \
         RETURN n.name, n.age } RETURN f()",
    );
    assert!(
        error.contains("UNION does not guarantee a single row result"),
        "{error}"
    );
    let error = err(
        "DEFINE FUNCTION f() { MATCH (n) RETURN n.name LIMIT 1 UNION MATCH (n) \
         RETURN count(n) AS a } RETURN f()",
    );
    assert!(
        error.contains("UNION does not guarantee a single row result"),
        "{error}"
    );
    // The restriction is the function body's scalar shape: procedure
    // bodies keep UNION.
    parse_and_lower(
        "DEFINE PROCEDURE p() { RETURN 1 AS a UNION RETURN 2 AS a } CALL p() YIELD a RETURN a",
    )
    .unwrap();
}

#[test]
fn procedure_output_signature_mismatches_are_rejected() {
    let error = err(
        "DEFINE PROCEDURE foo(x) :: (foo :: STRING, bar) { RETURN \"foo\" AS foo } \
         CALL foo(1) YIELD foo RETURN foo",
    );
    assert!(
        error.contains("Return column bar is missing to match output signature"),
        "{error}"
    );
    let error = err(
        "DEFINE PROCEDURE foo(x) :: (bar :: INT) { RETURN 123 AS baz } \
         CALL foo(1) YIELD baz RETURN baz",
    );
    assert!(
        error.contains("output signature of local procedure foo"),
        "{error}"
    );
}

#[test]
fn unaliased_procedure_returns_are_rejected() {
    let error = err("DEFINE PROCEDURE foo() { RETURN 123 } CALL foo() YIELD `123` RETURN 1");
    assert!(error.contains("must be aliased (use AS)"), "{error}");
}

#[test]
fn missing_yield_is_rejected_for_non_empty_bodies() {
    let error = err("DEFINE PROCEDURE foo() { RETURN 1 AS a } CALL foo() RETURN 1 AS one");
    assert!(
        error.contains("Procedure call inside a query does not support naming results implicitly."),
        "{error}"
    );
    // A FINISH (void) body needs no YIELD.
    parse_and_lower(
        "DEFINE PROCEDURE foo() { CREATE (n:Void {id: 1}) FINISH } \
         CALL foo() RETURN 1 AS one",
    )
    .unwrap();
}

/// The two terminal-name facts stay split at the call site: a FINISH
/// (void) body called with `YIELD *` reports its own missing-RETURN
/// rejection, not the unnameable-item message it used to share with
/// that fact.
#[test]
fn yield_star_on_a_finish_body_names_its_own_rejection() {
    let error = err("DEFINE PROCEDURE foo() { CREATE (n:Void {id: 1}) FINISH } \
         CALL foo() YIELD *");
    assert!(
        error.contains("a procedure body with no terminal RETURN cannot be yielded with `*`"),
        "{error}"
    );
}

#[test]
fn yielding_unknown_columns_is_rejected() {
    let error = err("DEFINE PROCEDURE foo() { RETURN 1 AS a } CALL foo() YIELD c AS y RETURN y");
    assert!(
        error.contains("The procedure return column c is not defined for this procedure."),
        "{error}"
    );
}

#[test]
fn distinct_on_local_functions_is_rejected() {
    let error = err("DEFINE FUNCTION f(x) = x RETURN f(DISTINCT x)");
    assert!(
        error.contains("DISTINCT cannot be used with the f() function"),
        "{error}"
    );
}

#[test]
fn variable_referencing_defaults_are_rejected() {
    let error = err("DEFINE FUNCTION f(x = y) = x RETURN f(1)");
    assert!(
        error.contains("default values of local callable parameters may not reference variables"),
        "{error}"
    );
}

#[test]
fn arity_mismatches_are_rejected() {
    let error = err("DEFINE FUNCTION f(a, b, c = 1) = a RETURN f(1, 2, 3, 4)");
    assert!(
        error.contains("expects at most 3 argument(s), got 4"),
        "{error}"
    );
    let error = err("DEFINE PROCEDURE p(a, b) { RETURN a AS r } CALL p(1) YIELD r RETURN r");
    assert!(
        error.contains("expects at least 2 argument(s), got 1"),
        "{error}"
    );
}

#[test]
fn function_invoking_function_resolves() {
    parse_and_lower(
        "DEFINE FUNCTION numberOfDigits(num) = CASE WHEN num = 0 THEN 1 \
         ELSE toInteger(ceil(log10(abs(num)+1))) END \
         DEFINE FUNCTION isEven(num) = CASE WHEN num % 2 = 0 THEN true ELSE false END \
         DEFINE FUNCTION hasEvenNumberOfDigits(num) = isEven(numberOfDigits(num)) \
         UNWIND [-11, -1, 0, 17, 100] AS x RETURN x, hasEvenNumberOfDigits(x)",
    )
    .unwrap();
}

#[test]
fn a_local_function_shadows_the_built_in_name() {
    // SHADOW-BUILT-IN-CALLABLE-PER-COMPILATION-UNIT: the local one
    // wins inside the unit.
    parse_and_lower("DEFINE FUNCTION abs(x) = x * -1 UNWIND [1, 2] AS n RETURN abs(n) AS a")
        .unwrap();
}

/// The declared parameter type's compile-time half (ADR-0917): an
/// argument whose statically-known kind contradicts the written type
/// is refused at the call site — the literal rule subsumed into the
/// kind rule, so the pinned literal sentence stays and the computed
/// expressions the literal rule never judged join it.
#[test]
fn statically_decided_argument_kinds_are_refused_at_call_sites() {
    for (query, sentence) in [
        // The pinned literal sentence, unchanged.
        (
            "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(true)",
            "Type mismatch: expected to be INTEGER but was BOOLEAN",
        ),
        // A declared-return call: `toString` is a String whatever its
        // argument spells.
        (
            "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(toString(1))",
            "Type mismatch: expected to be INTEGER but was STRING",
        ),
        // The temporal family's declared domain, wire-named.
        (
            "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(date())",
            "Type mismatch: expected to be INTEGER but was DATE",
        ),
        // A constant expression over literals keeps its decided kind.
        (
            "DEFINE PROCEDURE p(in :: STRING) :: (r) { RETURN in AS r } \
              CALL p(1 + 1) YIELD r RETURN r",
            "Type mismatch: expected to be STRING but was INTEGER",
        ),
        // A list's decided element kind refutes the declared element.
        (
            "DEFINE PROCEDURE p(in :: LIST<INTEGER>) :: (r) { RETURN in AS r } \
              CALL p(['a']) YIELD r RETURN r",
            "Type mismatch: expected to be LIST<INTEGER> but was LIST<STRING>",
        ),
        // A map literal refutes every scalar declared type.
        (
            "DEFINE PROCEDURE p(in :: INTEGER) :: (r) { RETURN in AS r } \
              CALL p({a: 1}) YIELD r RETURN r",
            "Type mismatch: expected to be INTEGER but was MAP",
        ),
        // A union names itself when every member refuses.
        (
            "DEFINE FUNCTION f(x :: INTEGER | FLOAT) = x RETURN f('a')",
            "Type mismatch: expected to be INTEGER | FLOAT but was STRING",
        ),
        // A defaulted parameter's computed default is judged like a
        // given argument.
        (
            "DEFINE FUNCTION f(x :: INTEGER = toString(1)) = x RETURN f()",
            "Type mismatch: expected to be INTEGER but was STRING",
        ),
    ] {
        let error = err(query);
        assert!(error.contains(sentence), "{query}: {error}");
    }
}

/// The admission table's pinned admissions stay admissions: the
/// numeric pair both directions, null against every declared type,
/// `ANY`, a union any member satisfies, a list's widening elements,
/// and every undecided argument (a variable, a parameter) deferring
/// to the runtime check.
#[test]
fn valid_typed_calls_still_lower() {
    for query in [
        // The numeric pair admits both directions (pinned).
        "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(1.5)",
        "DEFINE FUNCTION g(x :: FLOAT) = x RETURN g(1)",
        // Null fits every declared type; ANY admits everything.
        "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(null)",
        "DEFINE FUNCTION f(x :: ANY) = x RETURN f(date())",
        // A union admits through any member.
        "DEFINE FUNCTION f(x :: INTEGER | FLOAT) = x RETURN f(1.5)",
        "DEFINE FUNCTION f(x :: STRING | LIST<STRING>) = x RETURN f(trim(' a '))",
        // A list of the declared element kind, elements widening.
        "DEFINE PROCEDURE p(in :: LIST<INTEGER>) :: (r) { RETURN in AS r } \
          CALL p([1]) YIELD r RETURN r",
        "DEFINE PROCEDURE p(in :: LIST<FLOAT>) :: (r) { RETURN in AS r } \
          CALL p([1]) YIELD r RETURN r",
        // An undecided argument (a parameter, a variable) defers: the
        // runtime check owns it.
        "DEFINE PROCEDURE p(in :: LIST<INTEGER>) :: (r) { RETURN in AS r } \
          CALL p($l) YIELD r RETURN r",
        "DEFINE FUNCTION f(x :: INTEGER) = x UNWIND [1] AS a RETURN f(a)",
        // A declared-return call whose kind the type admits.
        "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(toInteger('1'))",
        "DEFINE FUNCTION f(x :: DURATION) = x RETURN f(duration('P1D'))",
        // A defaulted parameter's matching default.
        "DEFINE FUNCTION f(x :: INTEGER = 2) = x RETURN f()",
    ] {
        parse_and_lower(query).unwrap_or_else(|error| panic!("{query}: {error}"));
    }
}
