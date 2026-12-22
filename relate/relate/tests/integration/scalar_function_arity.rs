//! Scalar-function arity: a call outside its builtin row's argument window
//! is the typed arity rejection (Neo4j 42I13), never a null or a downstream
//! type error. The three sides here are zero-argument calls of a builtin
//! that needs arguments (LABS-667), calls above an exact or capped contract,
//! and named per-function windows (range's two-to-three, LABS-1307) — while
//! the nullary builtins keep returning values. The exhaustive guards are the
//! executor's own tests (the nullary rows locked to the verified set, every
//! row's contract behaviorally checked); this file is the engine-level smoke
//! of representative names.

use crate::common;

#[test]
fn nullary_calls_keep_returning_values() {
    let mut conn = common::fixtures::connection();
    // Representatives of the three nullary families — the clock/entropy
    // builtins, the constants, and the temporal constructors — asserting
    // the VALUE class, not just a row (a Null regression would also yield
    // one row).
    for name in ["timestamp", "rand", "e", "pi"] {
        let value = common::rows::scalar_one(&mut conn, &format!("RETURN {name}()"));
        assert!(
            matches!(value, relate::Value::Int(_) | relate::Value::Float(_)),
            "{name}(): {value:?}"
        );
    }
    for name in ["date", "datetime"] {
        let value = common::rows::scalar_one(&mut conn, &format!("RETURN {name}()"));
        assert!(
            matches!(value, relate::Value::Temporal(_)),
            "{name}(): {value:?}"
        );
    }
}

#[test]
fn every_other_zero_argument_call_is_an_arity_error() {
    let mut conn = common::fixtures::connection();
    // The Jepsen-shrunk one-liners (LABS-657 Class C) plus the rest of the
    // scalar set the shrinker's generator draws from — including the trim
    // pair the dispatcher owns (`trim` itself is refused earlier, by the
    // grammar).
    for name in [
        "toString",
        "toInteger",
        "toBoolean",
        "toBooleanOrNull",
        "toFloat",
        "coalesce",
        "abs",
        "ceil",
        "floor",
        "sign",
        "length",
        "size",
        "left",
        "right",
        "substring",
        "replace",
        "split",
        "range",
        "reverse",
        "lTrim",
        "rTrim",
    ] {
        let text = common::rows::err_text(conn.execute(&format!("RETURN {name}()")));
        assert!(
            text.contains("InvalidNumberOfArguments"),
            "{name}(): {text}"
        );
    }
    // `trim()` is refused before the dispatcher: the CIP-149 grammar makes
    // its argument non-optional, so the refusal is a parse error.
    let text = common::rows::err_text(conn.execute("RETURN trim()"));
    assert!(text.contains("parse error"), "{text}");
}

/// `range()` takes two or three arguments (verified live Neo4j 2026.10.1:
/// one is "Insufficient parameters for function 'range'", four is "Too many
/// parameters", both `Neo.ClientError.Statement.SyntaxError`), and the valid
/// shapes keep their values. LABS-1307: the one-argument call used to reach
/// the implementation and report a type error.
#[test]
fn range_takes_two_or_three_arguments() {
    let mut conn = common::fixtures::connection();
    for query in ["RETURN range(1)", "RETURN range(1, 2, 3, 4)"] {
        let text = common::rows::err_text(conn.execute(query));
        assert!(
            text.contains("InvalidNumberOfArguments")
                && text.contains("requires two to three arguments"),
            "{query}: {text}"
        );
    }
    assert_eq!(
        common::rows::scalar_one(&mut conn, "RETURN range(1, 3)"),
        common::values::list(vec![
            relate::Value::Int(1),
            relate::Value::Int(2),
            relate::Value::Int(3)
        ])
    );
    assert_eq!(
        common::rows::scalar_one(&mut conn, "RETURN range(1, 5, 2)"),
        common::values::list(vec![
            relate::Value::Int(1),
            relate::Value::Int(3),
            relate::Value::Int(5)
        ])
    );
}

/// The high side of the same contracts (verified against Neo4j 2026.09):
/// an exact-zero builtin refuses any argument, the temporal constructors
/// accept the (value, pattern) two-argument form but refuse a third, and
/// uuid's CIP-246 construction stops at two.
#[test]
fn calls_above_their_rows_contract_are_arity_errors() {
    let mut conn = common::fixtures::connection();
    for (query, requirement) in [
        ("RETURN e(1)", "requires no arguments"),
        ("RETURN rand(1)", "requires no arguments"),
        ("RETURN date(1, 2, 3)", "requires at most two arguments"),
        ("RETURN isnan(1, 2)", "requires exactly one argument"),
        // CIP-246's two-integer uuid construction stays valid; three is
        // refused (both verified live). (The temporal 2-arg literal form is
        // accepted by the front's temporal-literal lowering before the
        // dispatcher sees it — a separate lower-layer divergence, LABS-758.)
        ("RETURN uuid(1, 2, 3)", "requires at most two arguments"),
    ] {
        let text = common::rows::err_text(conn.execute(query));
        assert!(
            text.contains("InvalidNumberOfArguments") && text.contains(requirement),
            "{query}: {text}"
        );
    }
}

/// The shared-contract rows the reference server answers with its
/// direction-split sentence family (live 2026.10.2, probed 2026-12-05):
/// `tail`, `size`, `char_length`, `nullIf` and the `string.*` library
/// functions (`indexOf`, `join`, `regexReplace`) — too few is `Insufficient
/// parameters for function '<canonical name>'`, too many `Too many
/// parameters for …`, the canonical spelling however the user spelled
/// the name (`character_length` for both alias spellings, `nullIf`'s
/// CamelCase for every casing).
#[test]
fn the_shared_contract_rows_answer_the_reference_directed_sentences() {
    let mut conn = common::fixtures::connection();
    for (query, sentence) in [
        (
            "RETURN tail()",
            "Insufficient parameters for function 'tail'",
        ),
        (
            "RETURN tail([1], 2)",
            "Too many parameters for function 'tail'",
        ),
        (
            "RETURN size()",
            "Insufficient parameters for function 'size'",
        ),
        (
            "RETURN size(1, 2)",
            "Too many parameters for function 'size'",
        ),
        (
            "RETURN char_length()",
            "Insufficient parameters for function 'character_length'",
        ),
        (
            "RETURN character_length('a', 'b')",
            "Too many parameters for function 'character_length'",
        ),
        (
            "RETURN nullIf()",
            "Insufficient parameters for function 'nullIf'",
        ),
        (
            "RETURN NULLIF(1)",
            "Insufficient parameters for function 'nullIf'",
        ),
        (
            "RETURN nullif(1, 2, 3)",
            "Too many parameters for function 'nullIf'",
        ),
        (
            "RETURN string.indexOf('hello', 'l', 3) AS r",
            "Too many parameters for function 'string.indexOf'",
        ),
        (
            "RETURN string.indexOf('hello') AS r",
            "Insufficient parameters for function 'string.indexOf'",
        ),
        (
            "RETURN STRING.INDEXOF('hello', 'l', 3) AS r",
            "Too many parameters for function 'string.indexOf'",
        ),
        (
            "RETURN string.regexReplace('aaa', 'a', 'b', 1) AS r",
            "Too many parameters for function 'string.regexReplace'",
        ),
        (
            "RETURN string.regexReplace('aaa', 'a') AS r",
            "Insufficient parameters for function 'string.regexReplace'",
        ),
        (
            "RETURN string.join(['a', 'b'], ',', 1) AS r",
            "Too many parameters for function 'string.join'",
        ),
        (
            "RETURN string.join(['a', 'b']) AS r",
            "Insufficient parameters for function 'string.join'",
        ),
    ] {
        let text = common::rows::err_text(conn.execute(query));
        assert!(
            text.contains("InvalidNumberOfArguments") && text.contains(sentence),
            "{query}: {text}"
        );
    }
}

/// The `string.*` library functions accept their exact argument count
/// only.
#[test]
fn string_library_functions_accept_their_exact_arity() {
    let mut conn = common::fixtures::connection();
    for query in [
        "RETURN string.indexOf('hello', 'l') AS r",
        "RETURN string.regexReplace('aaa', 'a', 'b') AS r",
        "RETURN string.join(['a', 'b'], ',') AS r",
    ] {
        common::rows::run(&mut conn, query);
    }
}

/// Name and arity are resolved when the statement compiles, not when a row
/// first evaluates the call: an empty `MATCH` table (no row ever reaches
/// the projection), a short-circuited operand and an empty list's
/// comprehension body still refuse an unknown name or a call outside its
/// contract, with the error the evaluated call reports.
#[test]
fn an_unevaluated_call_is_resolved_at_compile_time() {
    let mut conn = common::fixtures::connection();
    for (query, token) in [
        (
            "MATCH (n:Nope) RETURN toInteger() AS v",
            "InvalidNumberOfArguments: tointeger() requires at least one argument",
        ),
        (
            "RETURN toInteger() AS v",
            "InvalidNumberOfArguments: tointeger() requires at least one argument",
        ),
        (
            "MATCH (n:Nope) RETURN range(1) AS v",
            "InvalidNumberOfArguments: range() requires two to three arguments",
        ),
        (
            "RETURN false AND toString(1, 2) = 'x' AS v",
            "InvalidNumberOfArguments: tostring() requires exactly one argument",
        ),
        (
            "MATCH (n:Nope) RETURN ANY(1) AS v",
            "UnknownFunction: unknown function ANY()",
        ),
        (
            "RETURN ANY(1) AS v",
            "UnknownFunction: unknown function ANY()",
        ),
        (
            "RETURN [x IN [] | single(x)] AS v",
            "UnknownFunction: unknown function single()",
        ),
        (
            "UNWIND [] AS x RETURN string.indexOf('hello', 'l', 3) AS r",
            "InvalidNumberOfArguments: Too many parameters for function 'string.indexOf'",
        ),
    ] {
        let text = common::rows::err_text(conn.execute(query));
        assert!(text.contains(token), "{query}: {text}");
    }
}

/// REL8-3114: the one cross-layer arity table consults ahead of the
/// per-name shape rule, matching live 2026.11.0 ("Too many parameters for
/// function 'length'"); before the unification `length` answered its shape
/// rule first (InvalidArgumentType).
#[test]
fn arity_answers_ahead_of_the_shape_rule() {
    let mut conn = common::fixtures::connection();
    common::rows::assert_rejected(
        &mut conn,
        "RETURN length('a', 'b')",
        "function requires one argument",
    );
}

/// The compile-time resolution leaves every valid call over an empty table
/// answering its rows: the aggregates, a quantifier in its list-predicate
/// form, and a builtin within its contract.
#[test]
fn valid_calls_over_an_empty_table_keep_their_answers() {
    let mut conn = common::fixtures::connection();
    let result = conn
        .query("MATCH (n:Nope) RETURN count(n) AS c, collect(n) AS l")
        .unwrap();
    assert_eq!(
        result.rows,
        vec![vec![relate::Value::Int(0), common::values::list(vec![])]]
    );
    for query in [
        "MATCH (n:Nope) RETURN toInteger('1') AS v",
        "MATCH (n:Nope) RETURN any(x IN [1] WHERE x > 0) AS v",
    ] {
        assert!(conn.query(query).unwrap().rows.is_empty(), "{query}");
    }
    assert_eq!(
        common::rows::scalar_one(&mut conn, "RETURN any(x IN [1] WHERE x > 0) AS v"),
        relate::Value::Bool(true)
    );
}
