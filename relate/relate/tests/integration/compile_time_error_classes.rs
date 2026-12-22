//! Compile-time static rejections carry Neo4j's SyntaxError class.
//!
//! Live Neo4j (2026.10.1, probed 2026-11-10) rejects a statement whose
//! literal argument types — or literal values — are statically invalid during
//! semantic analysis and reports `Neo.ClientError.Statement.SyntaxError`. A
//! value whose type is only known per row keeps the runtime TypeError class.
//! These rows pin one statement per family the front end decides. The file
//! also pins each rule's negative boundary once — the operand shapes the
//! rule must leave answering — because a class pin alone cannot catch a
//! rule grown past its boundary.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_ce_rejection, error_class_literal, refused_literal, scalar};

const SYNTAX: &str = "SyntaxError";

#[test]
fn statically_invalid_literal_arguments_are_syntax_errors() {
    let mut conn = connection();
    for (query, family) in [
        (
            "RETURN vector.similarity.cosine([true, false], [1, 0]) AS r",
            "vector similarity",
        ),
        ("RETURN vector([1, 2, 3], 3, STRING) AS r", "vector type"),
        (
            "RETURN vector([1, 2, 3], 0, INTEGER) AS r",
            "vector dimension",
        ),
        (
            "RETURN vector(\"1, 2, 3\", 3, INTEGER) AS r",
            "vector string form",
        ),
        ("RETURN vector([1, 2, 3]) AS r", "vector arity"),
        ("RETURN char_length([1, 2, 3])", "char_length"),
        ("RETURN NULLIF(1) AS x", "nullif arity"),
        (
            "RETURN format(date('2024-06-27'), 'yyyy', 'extra') AS x",
            "format arity",
        ),
        (
            "RETURN replace('woof', 'woof', 'meow', -1) AS r",
            "replace limit",
        ),
        ("RETURN date('2020-01-01', 42) AS x", "temporal pattern"),
        (
            "RETURN any(x IN 5 WHERE x > 0) AS result",
            "quantifier list",
        ),
        (
            "RETURN allReduce(acc = 0, x IN 5 | acc + x, acc < 5) AS result",
            "allReduce list",
        ),
        (
            "RETURN allReduce(acc = 0, x IN [1, 2, 3] | acc + x, acc) AS result",
            "allReduce predicate",
        ),
        (
            "RETURN reduce(a = 1, b in [date()] | a + b) AS r",
            "reduce temporal accumulator",
        ),
        (
            "MATCH (p) LIMIT -1 RETURN p.name",
            "standalone page statement",
        ),
        (
            "CALL { CREATE (n) } IN null CONCURRENT TRANSACTIONS",
            "in-transactions concurrency",
        ),
        (
            "RETURN [(a)-->(b) WHERE 123 | a] AS result",
            "static predicate",
        ),
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            SYNTAX,
            "{family}: `{query}`"
        );
    }
}

#[test]
fn static_statement_shape_rejections_are_syntax_errors() {
    let mut conn = connection();
    for (query, family) in [
        ("", "empty query"),
        ("\n", "newline-only query"),
        (
            "USE neo4j CALL { USE foo RETURN 1 AS x } RETURN x",
            "multiple graphs",
        ),
        (
            "MATCH p = ANY 0 (a)-[r]->(b) RETURN p",
            "path selector count",
        ),
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            SYNTAX,
            "{family}: `{query}`"
        );
    }
}

/// A literal temporal construction failure takes the *construction error's*
/// class: a text that cannot be parsed is the compile-time SyntaxError, while
/// an out-of-range zone offset is live Neo4j's ArgumentError. A bracketed
/// `GMT`/`UTC` zone carrying an offset tail names no zone region and rejects
/// as the SyntaxError class, whether the failure is the region parse's
/// unparsed remainder or the literal's whole-text match; a bracketed numeric
/// offset (`[+02:00]`, `[+02]`) names none either.
///
/// The rejection is a plan-time rule, so `EXPLAIN` raises it too. That is
/// deliberate (ADR-0566 item 5): a reference-engine probe accepts these under
/// `EXPLAIN` and raises a data exception only at execution, and the engine
/// keeps the earlier, statement-text rejection on every route.
#[test]
fn literal_temporal_failures_keep_their_class() {
    let mut conn = connection();
    for (query, class) in [
        ("RETURN date('2022-1') AS x", SYNTAX),
        ("RETURN date('not a date') AS x", SYNTAX),
        ("RETURN datetime('foo') AS x", SYNTAX),
        ("RETURN datetime('2024-02-29T10:15[GMT+2]') AS x", SYNTAX),
        (
            "RETURN datetime('2024-02-29T10:15[UTC+02:00]') AS x",
            SYNTAX,
        ),
        ("RETURN datetime('2024-02-29T10:15[+02:00]') AS x", SYNTAX),
        ("RETURN datetime('2024-02-29T10:15[+02]') AS x", SYNTAX),
        ("RETURN time('10:15[+02:00]') AS x", SYNTAX),
        (
            "RETURN datetime('2018-04-01T12:45:45+45') AS x",
            "ArgumentError",
        ),
        (
            "WITH time('12:34:56[Europe/Stockholm]') AS t RETURN t",
            "ArgumentError",
        ),
        ("RETURN duration('P1.5Y1M') AS x", "ArgumentError"),
    ] {
        // Plan-time rows raise the same class on every route, `EXPLAIN`
        // included, so each row is judged both ways.
        for statement in [query.to_string(), format!("EXPLAIN {query}")] {
            assert_eq!(
                error_class_literal(&mut conn, &statement),
                class,
                "`{statement}`"
            );
        }
    }
}

/// The runtime backstop keeps the TypeError class for a value whose type is
/// only known per row — the split live Neo4j makes.
#[test]
fn row_time_type_faults_stay_type_errors() {
    let mut conn = connection();
    conn.query("CREATE (:T {p: [1]})").unwrap();
    assert_eq!(
        error_class_literal(&mut conn, "MATCH (n:T) RETURN char_length(n.p) AS x"),
        "TypeError"
    );
    assert_eq!(
        error_class_literal(
            &mut conn,
            "UNWIND [1] AS x RETURN allreduce(acc = 0, y IN x | acc + y, acc < 5) AS r"
        ),
        "TypeError"
    );
}

/// A temporal value on the right of `IN` is the compile-time type mismatch:
/// the temporal-returning builtin family's declared result domain is one
/// temporal value or null, never a list, so live Neo4j 2026.11 (Cypher 25)
/// rejects `1 IN date('2024-02-29')` during semantic analysis (`expected
/// List<T> but was Date`) instead of answering it per row. The same
/// analysis reports the literal non-list right operands (`1 IN 2`,
/// `1 IN 'abc'`) — one family, one class. The family's accessor half
/// (REL8-2761): the clock spellings, `duration.between` and its
/// siblings, the epoch and truncate spellings, reject with their
/// constructor siblings.
#[test]
fn temporal_and_literal_in_right_operands_are_syntax_errors() {
    let mut conn = connection();
    for (query, family) in [
        ("RETURN 1 IN date('2024-02-29') AS c", "date"),
        ("RETURN 1 IN duration('P1D') AS c", "duration"),
        (
            "RETURN date('2024-02-29') IN date('2024-02-29') AS c",
            "date rhs",
        ),
        ("RETURN 'a' IN localtime('10:15') AS c", "localtime"),
        ("RETURN 1 IN time('10:15') AS c", "time"),
        ("RETURN 1 IN datetime('2024-02-29T10:15') AS c", "datetime"),
        (
            "RETURN 1 IN localdatetime('2024-02-29T10:15') AS c",
            "localdatetime",
        ),
        // The result type is the constructor's, not the arguments': every
        // argument spelling and the parenthesised call reject the same way.
        (
            "RETURN 1 IN (date('2024-02-29')) AS c",
            "parenthesised call",
        ),
        ("RETURN 1 IN date(null) AS c", "null argument"),
        (
            "RETURN 1 IN date({timezone: 'UTC'}) AS c",
            "clock-map argument",
        ),
        // The accessor spellings (REL8-2761).
        ("RETURN 1 IN date.realtime() AS c", "date.realtime"),
        (
            "RETURN 1 IN datetime.fromepoch(0, 0) AS c",
            "datetime.fromepoch",
        ),
        (
            "RETURN 1 IN duration.between(date('2024-01-01'), date('2024-02-01')) AS c",
            "duration.between",
        ),
        (
            "RETURN 1 IN duration.inMonths(date('2024-01-01'), date('2024-02-01')) AS c",
            "duration.inMonths",
        ),
        ("RETURN 1 IN date.truncate('year') AS c", "date.truncate"),
        ("RETURN 1 IN 2 AS c", "integer literal"),
        ("RETURN 1 IN 'abc' AS c", "string literal"),
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            SYNTAX,
            "{family}: `{query}`"
        );
    }
}

/// Unary `-` reads a number: a temporal-returning builtin call is the
/// compile-time mismatch — live Neo4j 2026.11 (Cypher 25) reports
/// `Type mismatch: expected Float or Integer but was <Kind>` during
/// semantic analysis, every temporal kind alike (the rule rejects the
/// whole declared domain, like its `IN`/boolean siblings) — while a
/// temporal value that reaches the negation per row (through a variable
/// or a subscript) keeps the runtime TypeError class, the split the
/// boolean-operand and `IN` rows above pin. The family's pinned sentence
/// and its answer-preservation rows live in `unary_minus_duration.rs`.
#[test]
fn temporal_negation_is_a_syntax_error_and_its_row_shapes_stay_type_errors() {
    let mut conn = connection();
    for (query, class) in [
        ("RETURN -duration('P1D') AS c", SYNTAX),
        (
            "RETURN -duration.between(date('2024-01-01'), date('2024-02-01')) AS c",
            SYNTAX,
        ),
        ("RETURN -date('2024-01-01') AS c", SYNTAX),
        ("RETURN -datetime('2024-02-29T10:15') AS c", SYNTAX),
        ("WITH duration('P1D') AS d RETURN -d AS c", "TypeError"),
        ("RETURN -[duration('P1D')][0] AS c", "TypeError"),
    ] {
        assert_eq!(error_class_literal(&mut conn, query), class, "`{query}`");
    }
}

/// The rule's negative boundary: a list or null right operand — a list of
/// temporal elements included — stays an answer, not an error.
#[test]
fn list_and_null_in_right_operands_stay_answers() {
    let mut conn = connection();
    for (query, expected) in [
        ("RETURN 1 IN [1, 2] AS c", relate::Value::Bool(true)),
        ("RETURN 1 IN null AS c", relate::Value::Null),
        (
            "RETURN date('2024-01-01') IN [date('2024-01-01')] AS c",
            relate::Value::Bool(true),
        ),
        (
            "RETURN 1 IN [date('2024-01-01')] AS c",
            relate::Value::Bool(false),
        ),
    ] {
        assert_eq!(scalar(&mut conn, query), expected, "`{query}`");
    }
}

/// A temporal-returning builtin in a boolean-operator operand position is
/// the compile-time type mismatch — the boolean-operator half of the same
/// declared-result-domain fact the `IN` rows above read: one temporal
/// value or null is never a boolean, so live Neo4j 2026.11 (Cypher 25)
/// rejects `date('2024-02-29') OR true` during semantic analysis
/// (`expected Boolean but was Date`). Either operand order — the
/// absorbing-constant fold cannot swallow a compile-time mismatch — and
/// every boolean operator; the shapes that failed at runtime before the
/// rule existed (`OR false`, `AND true`, `NOT`, `XOR`) fail one phase
/// earlier now, under the compile-time class live reports for all of
/// them. The accessor spellings (REL8-2761) read the same class.
#[test]
fn temporal_boolean_operator_operands_are_syntax_errors() {
    let mut conn = connection();
    for (query, family) in [
        ("RETURN date('2024-02-29') OR true AS c", "date or-true"),
        ("RETURN true OR date('2024-02-29') AS c", "true-or date"),
        ("RETURN date('2024-02-29') OR false AS c", "date or-false"),
        ("RETURN false OR date('2024-02-29') AS c", "false-or date"),
        ("RETURN date('2024-02-29') AND true AS c", "and"),
        ("RETURN date('2024-02-29') XOR true AS c", "xor"),
        ("RETURN NOT date('2024-02-29') AS c", "not"),
        ("RETURN duration('P1D') OR true AS c", "duration"),
        ("RETURN (date('2024-02-29')) OR true AS c", "parenthesised"),
        ("RETURN date(null) OR true AS c", "null argument"),
        (
            "RETURN date({timezone: 'UTC'}) OR true AS c",
            "clock-map argument",
        ),
        // The accessor spellings (REL8-2761).
        ("RETURN date.realtime() OR true AS c", "date.realtime"),
        (
            "RETURN duration.between(date('2024-01-01'), date('2024-02-01')) OR true AS c",
            "duration.between",
        ),
        (
            "WITH 1 AS x WHERE true OR date('2024-01-01') RETURN x",
            "where operand",
        ),
        // The bare WHERE root: the same compile-time class its nested
        // forms get (the pre-fix engine's runtime TypeError moved here).
        ("MATCH (n) WHERE date('2024-01-01') RETURN n", "where root"),
        (
            "MATCH (n) WHERE date.realtime() RETURN n",
            "clock where root",
        ),
        (
            "WITH 1 AS x WHERE date('2024-01-01') RETURN x",
            "with where root",
        ),
        (
            "CREATE (n {flag: date('2024-01-01') OR true})",
            "write-clause map",
        ),
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            SYNTAX,
            "{family}: `{query}`"
        );
    }
}

/// The rule's variable-bound half: a temporal value that reaches a
/// boolean operator through a *variable* is statically known through its
/// binding, so it rejects during semantic analysis like the direct call
/// — live 2026.10.2 (probed 2026-12-04) answers `UNWIND [date(…)] AS d
/// RETURN d OR false` with the compile-time `Type mismatch: expected
/// Boolean but was Date`; the pre-scope-pass engine answered it at
/// runtime only.
#[test]
fn variable_bound_temporal_boolean_operands_reject_at_compile_time_too() {
    let mut conn = connection();
    assert_eq!(
        error_class_literal(
            &mut conn,
            "UNWIND [date('2024-01-01')] AS d RETURN d OR false AS c"
        ),
        SYNTAX,
        "the operand is statically known through its binding"
    );
    let error = conn
        .query("UNWIND [date('2024-01-01')] AS d RETURN d OR false AS c")
        .unwrap_err()
        .to_string();
    assert!(error.contains("expected Boolean but was Date"), "{error}");
}

/// A statically-known STRING operand under a range subscript is the
/// compile-time list requirement: live Neo4j 2026.11 (Cypher 25) rejects
/// `'abc'[1..]` during semantic analysis (`Type mismatch: expected List<T>
/// but was String`), where Relate's runtime evaluator answered the
/// substring. The single-index form keeps its runtime rejection — one
/// detail, two phases.
#[test]
fn string_range_subscript_operands_are_syntax_errors() {
    let mut conn = connection();
    // One execution per row, both facets — the class the statement reports
    // and the text it ends with: the shared detail under its kind token,
    // composed from the one home, never a re-spelled copy. The
    // single-index row rides the same table — one detail, two phases.
    let subscript = format!(
        "{}: {}",
        relate_core::ErrorKind::InvalidArgumentType.as_str(),
        relate_core::SUBSCRIPT_LIST_OR_MAP_DETAIL
    );
    for (query, class) in [
        ("RETURN 'abc'[1..] AS c", SYNTAX),
        ("RETURN 'abc'[1..2] AS c", SYNTAX),
        ("RETURN 'abc'[..1] AS c", SYNTAX),
        ("RETURN ('a' + 'bc')[1..] AS c", SYNTAX),
        ("RETURN coalesce('abc'[1..], 'x') AS c", SYNTAX),
        ("EXPLAIN RETURN 'abc'[1..] AS c", SYNTAX),
        ("RETURN 'abc'[1] AS c", "TypeError"),
    ] {
        assert_ce_rejection(&mut conn, query, &subscript, class);
    }
}

/// The string rule's negative boundary: the operands it must leave
/// answering — lists and null keep their slice answers, a row-decided
/// STRING keeps today's substring (its type is only known per row; the
/// single-index form's runtime rejection rides the rejection table above).
#[test]
fn list_null_and_row_decided_range_subscripts_stay_answers() {
    let mut conn = connection();
    for (query, expected) in [
        ("RETURN [1, 2, 3][1..] AS c", common::values::ints(&[2, 3])),
        ("RETURN [1, 2, 3][..1] AS c", common::values::ints(&[1])),
        ("RETURN null[1..] AS c", relate::Value::Null),
        (
            "WITH head(['hello', 'x']) AS s RETURN s[1..] AS c",
            relate::Value::String("ello".into()),
        ),
    ] {
        assert_eq!(scalar(&mut conn, query), expected, "`{query}`");
    }
}

/// A list comprehension in a boolean position is the reference server's
/// own compile-time coercion refusal (live Neo4j 2026.11, Cypher 25:
/// "Coercion of list to boolean is not allowed. Please use
/// `NOT isEmpty(...)` instead.") — one class row per boolean position
/// the front end's policy covers, the code and GQLSTATUS pinned once on
/// the finding's shape. The sentence pins live with the position
/// coverage (`predicate_list_coercion.rs`, `boolean_operand_types.rs`).
#[test]
fn list_comprehension_boolean_positions_are_syntax_errors() {
    let mut conn = connection();
    for (query, family) in [
        (
            "MATCH (n:Person) WHERE [x IN n.tags | 1] RETURN n.name",
            "where root",
        ),
        ("RETURN NOT [x IN [1, 2] | x] AS c", "not operand"),
        (
            "RETURN [x IN [1, 2] | x] OR true AS c",
            "absorbing or operand",
        ),
        (
            "RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, [y IN [1] | y]) AS r",
            "allReduce predicate",
        ),
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            SYNTAX,
            "{family}: `{query}`"
        );
    }
    let error = refused_literal(
        &mut conn,
        "MATCH (n:Person) WHERE [x IN n.tags | 1] RETURN n.name",
    );
    let info = relate::error_info(&error);
    assert_eq!(
        info.neo4j_code, "Neo.ClientError.Statement.SyntaxError",
        "{error}"
    );
    assert_eq!(info.gql_status, "42N06", "{error}");
}
