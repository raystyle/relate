//! Declared parameter types on local callables, end to end
//! (ADR-0917): the compile-time refusals over statically-known argument
//! kinds, and the runtime refusals over the values only a row decides —
//! a variable, a parameter, a column yielded by an earlier call. A
//! submodule of the `local_callables` binary, so it shares the
//! process-level `local-callables` preview opt-in; the registry-path
//! twin of this coverage lives ungated in the `procedure_validation`
//! integration suite.

use relate::Value;

use super::{common, gated_connection};

/// The fixture pair the runtime case reads: a procedure that yields a
/// STRING and one that declares an INTEGER parameter.
const WORD_THEN_NUM: &str = "DEFINE PROCEDURE word() :: (out :: STRING) { RETURN 'x' AS out } \
     DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num }";

/// One query's refusal text, through the runner-and-reader family's one
/// extractor (`common::rows::err_text`) over this binary's gated
/// connection — the preview opt-in stays local to the crate, the error
/// reading composes the canonical helper.
fn error_of(query: &str) -> String {
    common::rows::err_text(gated_connection().query(query))
}

/// The family's founding compile-time case, carried from the call-site
/// suite: a literal contradicting the declared type, at both call
/// positions; NULL fitting every declared type; the numeric widening;
/// and the non-literal argument that stays the runtime check's.
#[test]
fn a_literal_argument_contradicting_the_declared_type_is_rejected() {
    let mut c = gated_connection();
    for call in ["CALL typed(true)", "CALL typed(true) YIELD v RETURN v"] {
        let err = c
            .query(&format!(
                "DEFINE PROCEDURE typed(x :: INTEGER) :: (v :: INTEGER) {{ RETURN x AS v }} {call}"
            ))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Type mismatch: expected to be INTEGER but was BOOLEAN"),
            "{call}: {err}"
        );
    }
    // NULL fits every (nullable) parameter type and an INTEGER widens to FLOAT.
    c.query(
        "DEFINE PROCEDURE typed(x :: INTEGER) :: (v :: INTEGER) { RETURN x AS v } CALL typed(null)",
    )
    .unwrap();
    c.query("DEFINE PROCEDURE f(x :: FLOAT) :: (v :: FLOAT) { RETURN x AS v } CALL f(1)")
        .unwrap();
    // A matching literal, and a non-literal argument, still run.
    let r = c
        .query(
            "DEFINE PROCEDURE typed(x :: INTEGER) :: (v :: INTEGER) { RETURN x AS v } \
             WITH 3 AS n CALL typed(n) YIELD v RETURN v",
        )
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Int(3));
}

#[test]
fn computed_arguments_are_refused_at_compile_time() {
    for (query, sentence) in [
        // A declared-return call is a String whatever its argument
        // spells.
        (
            "DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num } \
              CALL num(toString(1)) YIELD num RETURN num",
            "Type mismatch: expected to be INTEGER but was STRING",
        ),
        // The temporal family's declared domain.
        (
            "DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num } \
              CALL num(date()) YIELD num RETURN num",
            "Type mismatch: expected to be INTEGER but was DATE",
        ),
        // A list literal's decided element kind.
        (
            "DEFINE PROCEDURE nums(in :: LIST<INTEGER>) :: (num) { RETURN in AS num } \
              CALL nums(['a']) YIELD num RETURN num",
            "Type mismatch: expected to be LIST<INTEGER> but was LIST<STRING>",
        ),
        // A function call site is judged exactly like a procedure's.
        (
            "DEFINE FUNCTION f(x :: INTEGER) = x RETURN f(toUpper('a'))",
            "Type mismatch: expected to be INTEGER but was STRING",
        ),
    ] {
        let error = error_of(query);
        assert!(error.contains(sentence), "{query}: {error}");
        // The refusal is compile-time: the sentence's class is the
        // syntax error's.
        assert!(
            error.starts_with("syntax error"),
            "{query}: the refusal must be compile-time, got: {error}"
        );
    }
}

#[test]
fn runtime_values_are_refused_with_the_typed_error() {
    // A column yielded by an earlier call: `word()` yields a STRING into
    // an INTEGER parameter — only the row decides, so the refusal is the
    // runtime one, under the typed InvalidArgumentType class.
    let error = error_of(&format!(
        "{WORD_THEN_NUM} CALL word() YIELD out CALL num(out) YIELD num RETURN num"
    ));
    assert!(
        error.contains(
            "InvalidArgumentType: local callable parameter `in` expects INTEGER but was STRING"
        ),
        "{error}"
    );
    assert!(
        error.starts_with("type error"),
        "the runtime refusal carries the type-error class, got: {error}"
    );
    // A variable's value decides per row: the first row passes, the
    // second refuses.
    let error = error_of(
        "DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num } \
          UNWIND [1, 'a'] AS v CALL num(v) YIELD num RETURN num",
    );
    assert!(
        error.contains(
            "InvalidArgumentType: local callable parameter `in` expects INTEGER but was STRING"
        ),
        "{error}"
    );
    // A mixed list is not a LIST<INTEGER> even though a list it is.
    let error = error_of(
        "DEFINE PROCEDURE nums(in :: LIST<INTEGER>) :: (num) { RETURN in AS num } \
          UNWIND [[1], [1, 'a']] AS v CALL nums(v) YIELD num RETURN num",
    );
    assert!(
        error.contains(
            "InvalidArgumentType: local callable parameter `in` expects LIST<INTEGER> \
             but was LIST<STRING | INTEGER>"
        ),
        "{error}"
    );
}

#[test]
fn typed_runtime_values_admit_through_the_parameter_rule() {
    let mut c = gated_connection();
    // The numeric pair both directions, a null into a declared type, and
    // a matching yielded column all keep running.
    let r = c
        .query(
            "DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num } \
              CALL num(1.5) YIELD num RETURN num",
        )
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Float(1.5));
    let r = c
        .query(
            "DEFINE PROCEDURE flo(in :: FLOAT) :: (f) { RETURN in AS f } \
              CALL flo(1) YIELD f RETURN f",
        )
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Int(1));
    let r = c
        .query(
            "DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num } \
              CALL num(null) YIELD num RETURN num",
        )
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Null);
    // The matching yield chain runs end to end.
    let r = c
        .query(&format!(
            "{WORD_THEN_NUM} DEFINE PROCEDURE wordnum(w :: STRING, n :: INTEGER) \
              :: (joined :: STRING) {{ RETURN w + toString(n) AS joined }} \
              CALL word() YIELD out CALL num(1) YIELD num \
              CALL wordnum(out, num) YIELD joined RETURN joined"
        ))
        .unwrap();
    assert_eq!(r.rows[0][0], Value::String("x1".into()));
}

#[test]
fn typed_parameters_of_every_call_form_are_enforced() {
    // The standalone form (implicit arguments from parameters).
    use std::collections::BTreeMap;
    let mut c = gated_connection();
    let error = c
        .query_with_params(
            "DEFINE PROCEDURE num(in :: INTEGER) :: (num) { RETURN in AS num } CALL num",
            BTreeMap::from([("in".to_string(), Value::String("x".into()))]),
        )
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "InvalidArgumentType: local callable parameter `in` expects INTEGER but was STRING"
        ),
        "{error}"
    );
    // The defaulted parameter's own default is judged at compile time.
    let error = error_of("DEFINE FUNCTION f(x :: INTEGER = toString(1)) = x RETURN f()");
    assert!(
        error.contains("Type mismatch: expected to be INTEGER but was STRING"),
        "{error}"
    );
    // A typed function keeps the subquery rewrite (never the inline
    // expansion), so its runtime check still fires.
    let error = error_of("DEFINE FUNCTION f(x :: INTEGER) = x UNWIND ['a'] AS v RETURN f(v)");
    assert!(
        error.contains(
            "InvalidArgumentType: local callable parameter `x` expects INTEGER but was STRING"
        ),
        "{error}"
    );
    // A union's members and ANY admit everything they declare.
    let mut c = gated_connection();
    let r = c
        .query(
            "DEFINE PROCEDURE pick(in :: INTEGER | FLOAT) :: (out :: STRING) \
              { RETURN toString(in) AS out } CALL pick(2) YIELD out RETURN out",
        )
        .unwrap();
    assert_eq!(r.rows[0][0], Value::String("2".into()));
}
