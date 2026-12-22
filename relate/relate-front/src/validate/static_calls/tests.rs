use super::*;

// ---- Statically-typed builtin-call arguments: compile-time rejections ----
//
// Neo4j rejects a *literal* argument of the wrong type (or outside its
// value domain) during semantic analysis; the front end owns that
// decision, and the runtime evaluator keeps its backstop for values whose
// type is only known per row. These tests pin the compile-time half.

fn parse_and_check_static_calls(query: &str) -> Result<(), EngineError> {
    let stmt = relate_parser::parse(query).expect("parse");
    validate_static_call_types(StmtRef::Real(&stmt), PreviewFeatures::none())
}

fn assert_rejected(queries: &[&str]) {
    for query in queries {
        assert!(
            parse_and_check_static_calls(query).is_err(),
            "`{query}` must be rejected at compile time"
        );
    }
}

fn assert_accepted(queries: &[&str]) {
    for query in queries {
        assert!(
            parse_and_check_static_calls(query).is_ok(),
            "`{query}` must not be rejected by the static pass"
        );
    }
}

/// `query` is the compile-time `InvalidArgumentType` mismatch naming the
/// `expected` phrase and the argument's `kind` — the families' one pinned
/// sentence.
fn assert_static_mismatch(query: &str, expected: &str, kind: &str) {
    let err = parse_and_check_static_calls(query)
        .expect_err(&format!("`{query}` must be rejected at compile time"));
    assert_eq!(err.kind(), ErrorKind::InvalidArgumentType, "{query}");
    assert_eq!(
        err.to_string(),
        format!("InvalidArgumentType: Type mismatch: expected {expected} but was {kind}"),
        "{query}"
    );
}

#[test]
fn vector_constructor_static_rejections() {
    assert_rejected(&[
        // Unsupported / null coordinate type.
        "RETURN vector([1, 2, 3], 3, STRING) AS r",
        "RETURN vector([1, 2, 3], 3, ANY) AS r",
        "RETURN vector([1, 2, 3], 3, null) AS r",
        // Dimension outside 1..=4096.
        "RETURN vector([1, 2, 3], 0, INTEGER) AS r",
        "RETURN vector([1, 2, 3], -5, INTEGER) AS r",
        "RETURN vector([1, 2, 3], 8192, INTEGER) AS r",
        // A statically non-integer dimension is the same literal gate.
        "RETURN vector([1, 2, 3], 'three', INTEGER) AS r",
        "RETURN vector([1, 2, 3], 3.5, INTEGER) AS r",
        // Non-numeric coordinate literal.
        "RETURN vector([true], 1, INTEGER) AS r",
        // Malformed string-coordinate literal.
        "RETURN vector(\"1, 2, 3\", 3, INTEGER) AS r",
        "RETURN vector(\"[1, 2, 3\", 3, INTEGER) AS r",
        "RETURN vector(\"[6 005, 5]\", 2, FLOAT32) AS r",
        // The grammar admits any argument list; the shared arity contract
        // owns the count.
        "RETURN vector() AS r",
        "RETURN vector([1, 2, 3]) AS r",
        "RETURN vector([1, 2, 3], 3, INTEGER, 4) AS r",
        // The two-argument form (ADR-0822) keeps every check the first
        // two positions carried: the dimension bound, the integer gate
        // and the coordinate literal.
        "RETURN vector([1, 2, 3], 0) AS r",
        "RETURN vector([1, 2, 3], -5) AS r",
        "RETURN vector([1, 2, 3], 8192) AS r",
        "RETURN vector([1, 2, 3], 'three') AS r",
        "RETURN vector([1, 2, 3], 3.5) AS r",
        "RETURN vector([true], 1) AS r",
        "RETURN vector(\"[1, 2, 3\", 3) AS r",
    ]);
    assert_accepted(&[
        "RETURN vector([1, 2, 3], 3, INTEGER) AS r",
        "RETURN vector(\"[1, 2, 3]\", 3, INTEGER) AS r",
        // A non-numeric but valid value token is live's run-time type
        // mismatch, not a compile-time input error.
        "RETURN vector(\"[foo, bar]\", 2, INTEGER) AS r",
        // A caller's own parameter keeps the runtime decision.
        "RETURN vector($p, 3, INTEGER) AS r",
        // The omitted kind is the default kind (ADR-0822 §1).
        "RETURN vector([1, 2, 3], 3) AS r",
        "RETURN vector(\"[1, 2, 3]\", 3) AS r",
        "RETURN vector($p, 3) AS r",
    ]);
}

#[test]
fn vector_similarity_static_argument_types() {
    assert_rejected(&[
        "RETURN vector.similarity.cosine(42, [1, 0]) AS r",
        "RETURN vector.similarity.euclidean([1, 0], 'not a vector') AS r",
        "RETURN vector.similarity.cosine([true, false], [1, 0]) AS r",
        "RETURN vector.similarity.cosine(['a', 'b'], [1, 0]) AS r",
        "RETURN vector.similarity.cosine([[1, 2], [3, 4]], [1, 0]) AS r",
    ]);
    assert_accepted(&[
        "RETURN vector.similarity.cosine([1, 0], [1, 0]) AS r",
        // A null element is a value-level (runtime) fault, not a static
        // type fault.
        "RETURN vector.similarity.cosine([1, null], [1, 0]) AS r",
        "RETURN vector.similarity.cosine($p, [1, 0]) AS r",
    ]);
}

#[test]
fn string_and_arity_static_rejections() {
    assert_rejected(&[
        "RETURN char_length([1, 2, 3])",
        "RETURN character_length(42)",
        "RETURN NULLIF(1) AS x",
        "RETURN NULLIF(1, 2, 3) AS x",
        "RETURN format(date('2024-06-27'), 'yyyy', 'extra') AS x",
        "RETURN replace('woof', 'woof', 'meow', -1) AS x",
    ]);
    assert_accepted(&[
        "RETURN char_length('abc')",
        "RETURN char_length($p)",
        "RETURN NULLIF(1, 2) AS x",
        "RETURN format(date('2024-06-27'), 'yyyy') AS x",
        "RETURN replace('woof', 'woof', 'meow', 1) AS x",
        // A non-integer limit keeps the runtime `TypeError` the corpus
        // pins; the literal integer gate does not apply at this site.
        "RETURN replace('woof', 'woof', 'meow', 'one') AS x",
    ]);
}

/// The shared contract carries a bare detail; the typed channel adds
/// the `InvalidNumberOfArguments` token exactly once. Both alias
/// spellings render the one text — the reference's direction-split
/// sentences (live 2026.10.2, probed 2026-12-05: the canonical
/// spelling however the user spelled the name, `nullIf`'s CamelCase
/// included).
#[test]
fn char_length_and_nullif_arity_rejections_render_the_directed_sentences() {
    for (query, sentence) in [
        (
            "RETURN char_length() AS x",
            "Insufficient parameters for function 'character_length'",
        ),
        (
            "RETURN character_length('a', 'b') AS x",
            "Too many parameters for function 'character_length'",
        ),
        (
            "RETURN nullIf() AS x",
            "Insufficient parameters for function 'nullIf'",
        ),
        (
            "RETURN NULLIF(1) AS x",
            "Insufficient parameters for function 'nullIf'",
        ),
        (
            "RETURN nullif(1, 2, 3) AS x",
            "Too many parameters for function 'nullIf'",
        ),
    ] {
        let err = parse_and_check_static_calls(query).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidNumberOfArguments, "{query}");
        assert_eq!(
            err.to_string(),
            format!("InvalidNumberOfArguments: {sentence}"),
            "{query}"
        );
    }
}

/// `keys()`'s wrong-count call is the compile-time arity rejection
/// — the reference server's own direction-split sentences (live
/// 2026.10.2, probed 2026-12-04 in both dialect modes: too few is
/// `Insufficient parameters…`, too many is `Too many parameters…`)
/// — and it wins ahead of the boolean-position coercion the call's
/// list return would raise: the call-argument rules run before the
/// operator rules, and the arity guard declines the boolean
/// policy's own answer for the call.
#[test]
fn keys_wrong_count_is_the_arity_rejection_ahead_of_any_coercion() {
    for (query, sentence) in [
        (
            "RETURN keys() AS x",
            "Insufficient parameters for function 'keys'",
        ),
        (
            "RETURN keys(1, 2) AS x",
            "Too many parameters for function 'keys'",
        ),
    ] {
        let err = parse_and_check_static_calls(query).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidNumberOfArguments, "{query}");
        assert_eq!(
            err.to_string(),
            format!("InvalidNumberOfArguments: {sentence}"),
            "{query}"
        );
    }
    // The boolean-position battery's own pass admits the call — the
    // arity guard declines its answer — so the call-argument rules'
    // rejection (the first pass in the boundary's sequence) is the
    // one that reaches the user; the engine-level pin
    // (`a_malformed_call_answers_its_own_rejection_first`) covers
    // the sequence end to end.
    assert!(super::super::static_types::parse_and_check_static_ops(
        "MATCH (n) WHERE keys() RETURN n"
    )
    .is_ok());
}

/// The statically-typed input table's literal half — the
/// case-conversion family and `char_length()` — rejects a
/// statically-known non-string argument with live's sentence
/// (2026.10.2: `Type mismatch: expected String but was Integer`, the
/// CamelCase kind name, whatever the called spelling), under the
/// InvalidArgumentType class the front boundary reports as a
/// SyntaxError. The table's other families (trim, split, the numeric
/// and entity slots, …) carry the same rule through the one shared
/// per-call check; their pins live in `static_args`' tests.
#[test]
fn static_string_inputs_reject_a_statically_non_string_argument() {
    for (query, expected, kind) in [
        ("RETURN char_length(42) AS v", "String", "Integer"),
        // A list literal renders its uniform element kind (live:
        // `… but was List<Integer>`).
        (
            "RETURN character_length([1]) AS v",
            "String",
            "List<Integer>",
        ),
        ("RETURN toUpper(1) AS v", "String", "Integer"),
        ("RETURN toUpper(true) AS v", "String", "Boolean"),
        ("RETURN toUpper(1.5) AS v", "String", "Float"),
        ("RETURN toUpper(['a']) AS v", "String", "List<String>"),
        ("RETURN toUpper({a: 1}) AS v", "String", "Map"),
        ("RETURN toLower(['ABC']) AS v", "String", "List<String>"),
        ("RETURN UPPER(1) AS v", "String", "Integer"),
        ("RETURN LOWER(true) AS v", "String", "Boolean"),
        ("RETURN upper([1, 2, 3]) AS v", "String", "List<Integer>"),
        ("RETURN lower({a: 1}) AS v", "String", "Map"),
        // Decided constant expressions, not only literals.
        ("RETURN toLower(1 + 2) AS v", "String", "Integer"),
        ("RETURN toUpper(1 / 0) AS v", "String", "Integer"),
        ("RETURN toUpper(-1.5) AS v", "String", "Float"),
        ("RETURN toUpper(1 = 1) AS v", "String", "Boolean"),
        ("RETURN toUpper(NOT true) AS v", "String", "Boolean"),
        // Every position the clause walk reaches: an empty MATCH, a
        // never-taken branch, a short-circuited operand, a SET value.
        ("MATCH (n:Nope) RETURN toUpper(1) AS v", "String", "Integer"),
        (
            "RETURN CASE WHEN false THEN toUpper(1) END AS v",
            "String",
            "Integer",
        ),
        (
            "RETURN false AND toUpper(1) = 'X' AS v",
            "String",
            "Integer",
        ),
        (
            "MATCH (n:Nope) SET n.p = toLower(true)",
            "String",
            "Boolean",
        ),
        // The family's other positions: a non-string input, a non-integer
        // length or start.
        ("RETURN toLower(1) AS x", "String", "Integer"),
        ("RETURN split(1, ',') AS x", "String", "Integer"),
        ("RETURN substring(1, 0) AS x", "String", "Integer"),
        ("RETURN left('a', 'b') AS x", "Integer", "String"),
    ] {
        assert_static_mismatch(query, expected, kind);
    }
}

/// What stays green in the battery's env-less half: a STRING or NULL
/// argument, every argument whose type this pass cannot decide — a
/// property read, an unbound parameter, a call whose declared return
/// no table carries, a `+` with a null operand — and every other
/// argument count. The clause-ordered pass (`static_args`) owns the
/// verdicts that need the surrounding scope: a variable carrying a
/// statically-known kind, a bound parameter, an entity.
#[test]
fn static_string_inputs_keep_strings_null_runtime_typed_values_and_other_counts() {
    assert_accepted(&[
        "RETURN toUpper('a') AS v",
        "RETURN toLower(null) AS v",
        "RETURN UPPER('a' + 1) AS v",
        "RETURN toUpper($p) AS v",
        "MATCH (n) RETURN toLower(n.name) AS v",
        "WITH 1 AS x RETURN toUpper(x) AS v",
        "RETURN toUpper(toString(1)) AS v",
        "RETURN toUpper(null + 1) AS v",
        "RETURN toUpper(1, 2) AS v",
        "RETURN toUpper() AS v",
    ]);
}

/// The temporal pattern and the `=~` operand (the operator pass's
/// site) render the same STRING mismatch sentence the builtin inputs
/// do (live: `… but was Integer`), each under its own class.
#[test]
fn every_string_operand_site_renders_the_one_mismatch_sentence() {
    type Pass = fn(&str) -> Result<(), EngineError>;
    let operator_pass: Pass = super::super::static_types::parse_and_check_static_ops;
    for (query, pass) in [
        (
            "RETURN date('2020-01-01', 42) AS x",
            parse_and_check_static_calls as Pass,
        ),
        ("RETURN toUpper(42) AS x", parse_and_check_static_calls),
        ("WITH 'a' AS a WHERE a =~ 13 RETURN a", operator_pass),
    ] {
        let err = pass(query).unwrap_err();
        assert!(
            err.to_string()
                .ends_with("Type mismatch: expected String but was Integer"),
            "{query}: {err}"
        );
    }
}

#[test]
fn temporal_pattern_static_rejections() {
    // A literal that cannot *construct* is the planner's rejection (its
    // class follows the construction error);
    // `relate::tests::compile_time_error_classes` covers the end-to-end
    // `date('2022-1')` class.
    assert_rejected(&[
        "RETURN date('2020-01-01', 42) AS x",
        "RETURN duration('5 seconds', 42) AS x",
    ]);
    assert_accepted(&[
        "RETURN date('2020-01-01') AS x",
        "RETURN datetime('2020-01-01T00:00:00Z') AS x",
        // A caller's own parameter keeps the runtime decision.
        "RETURN date($p) AS x",
    ]);
}

#[test]
fn quantifier_and_allreduce_static_operand_types() {
    assert_rejected(&[
        "RETURN any(x IN 5 WHERE x > 0) AS result",
        "RETURN allReduce(acc = 0, x IN 5 | acc + x, acc < 5) AS result",
    ]);
    assert_accepted(&[
        "RETURN any(x IN [1, 2] WHERE x > 0) AS result",
        "RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, acc < 5) AS result",
        "RETURN any(x IN $l WHERE x > 0) AS result",
    ]);
}

/// The boolean-position rules at the `allReduce()` predicate: one
/// row per rule, the rejection and its own sentence asserted
/// together — the literal and temporal operand-mismatch rules this
/// position's own sentence, the list rule its one coercion
/// sentence. One sentence per rule across every boolean position,
/// and no query executed twice.
#[test]
fn all_reduce_predicate_shapes_reject_with_their_rules_sentences() {
    for (query, sentence) in [
        // The predicate is the accumulator itself, whose static type
        // is the integer init expression — the literal rule.
        (
            "RETURN allReduce(acc = 0, x IN [1, 2, 3] | acc + x, acc) AS result",
            "allReduce() predicate must be boolean",
        ),
        // ADR-0715's builtin rule reaches this position too: a
        // list-returning call as the predicate is the same knowable
        // violation, under the list rule's one sentence (live
        // 2026.10.2: the call arm answers the comprehension arm's).
        (
            "RETURN allReduce(acc = true, x IN [1, 2] | acc, tail([1])) AS result",
            "Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.",
        ),
        // The temporal constructor's declared result domain is never
        // a boolean either — the third rule, back at this position's
        // own sentence.
        (
            "RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, date('2024-01-01')) AS result",
            "allReduce() predicate must be boolean",
        ),
        // The family's non-constructor half reads the same position
        // (REL8-2761): a clock spelling as the predicate.
        (
            "RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, date.realtime()) AS result",
            "allReduce() predicate must be boolean",
        ),
        // A list comprehension as the predicate: the comprehension
        // rule's own coercion sentence, at this boolean position too.
        (
            "RETURN allReduce(acc = 0, x IN [1, 2] | acc + x, [y IN [1] | y]) AS result",
            "Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.",
        ),
    ] {
        let err = parse_and_check_static_calls(query)
            .expect_err(&format!("`{query}` must be rejected at compile time"));
        let text = err.to_string();
        assert!(text.contains(sentence), "`{query}`: {text}");
    }
}

#[test]
fn in_transactions_concurrency_is_statically_typed() {
    assert_rejected(&["CALL { CREATE (n) } IN null CONCURRENT TRANSACTIONS"]);
    assert_accepted(&["CALL { CREATE (n) } IN 2 CONCURRENT TRANSACTIONS"]);
}

// ---- ADR-0688: toString() renders every list — no static rejection ----

#[test]
fn tostring_accepts_every_list_literal_and_the_ornull_spelling() {
    // Every list spelling plans statically — homogeneous literals
    // included (ADR-0688: the value layer renders them; the old
    // static homogeneous-`LIST<T>` rejection is retired) —
    // and `toStringOrNull()` never raises here.
    assert_accepted(&[
        "RETURN toString([1, 2]) AS result",
        "RETURN toString(['a', 'b']) AS result",
        "RETURN toString([true, false]) AS result",
        "RETURN toString([1, 2.0]) AS result",
        "RETURN toString([[1]]) AS result",
        "RETURN toString([{a: 1}]) AS result",
        "RETURN toString([1 + 1, 2]) AS result",
        "CYPHER 25 RETURN toString([1, 2]) AS result",
        "RETURN toString([]) AS result",
        "RETURN toString([1, 'a']) AS result",
        "RETURN toString([1, null, 'a']) AS result",
        "RETURN toString([true, null]) AS result",
        "RETURN toString($p) AS result",
        "UNWIND [[1, 2]] AS xs RETURN toString(xs) AS result",
        "MATCH (n) RETURN toString(n.ids) AS result",
        "RETURN toString(1) AS result",
        "RETURN toString({a: 1}) AS result",
        "RETURN toStringOrNull([1, 2]) AS result",
        "RETURN toStringOrNull(['a', 'b']) AS result",
    ]);
}

/// REL8-2289: `keys()` statically rejects a literal of the wrong kind
/// with live's full 22G03 sentence — one row per statically-typed
/// kind outside the map-or-null family.
#[test]
fn keys_rejects_a_wrong_kind_literal_with_lives_text() {
    for (query, kind) in [
        ("RETURN keys('HELLO')", "String"),
        ("RETURN keys(1)", "Integer"),
        ("RETURN keys(true)", "Boolean"),
        ("RETURN keys([1, 2])", "List"),
        ("RETURN keys(1.5)", "Float"),
    ] {
        let err = parse_and_check_static_calls(query)
            .expect_err(&format!("`{query}` must be rejected at compile time"));
        let want = format!("Type mismatch: expected Map, Node or Relationship but was {kind}");
        assert!(
            err.to_string().contains(&want),
            "`{query}` must carry `{want}`, got {err}"
        );
    }
}

/// `properties()` renders its rejected kind through the same
/// CamelCase mapping `keys()` uses — pinned so the shared rendering
/// cannot drift between the two texts.
#[test]
fn properties_rejects_a_wrong_kind_literal_with_the_shared_rendering() {
    let err = parse_and_check_static_calls("RETURN properties('x')")
        .expect_err("properties('x') must be rejected at compile time");
    assert!(
        err.to_string()
            .contains("properties() requires a node, relationship, or map, got String"),
        "properties() must render the kind through camel_name, got {err}"
    );
}

#[test]
fn keys_null_map_and_runtime_operands_stay_green() {
    assert_accepted(&[
        "RETURN keys(null) AS k",
        "RETURN keys({a: 1}) AS k",
        "MATCH (n) RETURN keys(n) AS k",
        "WITH 's' AS x RETURN keys(x) AS k",
    ]);
}

/// The math, aggregate and entity families (live 2026.10.1): a
/// statically-known wrong-kind argument is the compile-time mismatch
/// whatever the row count — an empty `UNWIND` and a never-taken `CASE`
/// branch included — with live's expected phrase per slot.
#[test]
fn math_aggregate_and_entity_inputs_reject_a_wrong_kind_argument() {
    for (query, expected, kind) in [
        ("UNWIND [] AS u RETURN log('a') AS x", "Float", "String"),
        (
            "RETURN CASE WHEN false THEN log('a') ELSE 1 END AS x",
            "Float",
            "String",
        ),
        ("RETURN ln(true) AS x", "Float", "Boolean"),
        ("RETURN log10([1]) AS x", "Float", "List<Integer>"),
        ("RETURN exp({a: 1}) AS x", "Float", "Map"),
        ("RETURN sin(date()) AS x", "Float", "Date"),
        ("RETURN cosh('a') AS x", "Float", "String"),
        ("RETURN ceiling('a') AS x", "Float", "String"),
        ("RETURN atan2(1, 'a') AS x", "Float", "String"),
        ("RETURN isNaN('a') AS x", "Float or Integer", "String"),
        ("RETURN round('a') AS x", "Float", "String"),
        (
            "RETURN round(1.5, 'a') AS x",
            "Float, Integer or Number",
            "String",
        ),
        ("RETURN round(1.5, 1, 1) AS x", "String", "Integer"),
        (
            "UNWIND [] AS u RETURN sum('a') AS x",
            "Float, Integer or Duration",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN avg(date()) AS x",
            "Float, Integer or Duration",
            "Date",
        ),
        (
            "UNWIND [] AS u RETURN stDev(duration('P1D')) AS x",
            "Float",
            "Duration",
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
            "UNWIND [] AS u RETURN percentileCont('a', 0.5) AS x",
            "Float",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN percentile_cont('a', 0.5) AS x",
            "Float",
            "String",
        ),
        (
            "UNWIND [] AS u RETURN percentile_disc('a', 0.5) AS x",
            "Float or Integer",
            "String",
        ),
        ("RETURN type(1) AS x", "Relationship", "Integer"),
        ("RETURN last(1) AS x", "List<T>", "Integer"),
        ("RETURN labels(1) AS x", "Node", "Integer"),
        ("RETURN nodes(1) AS x", "Path", "Integer"),
        ("RETURN tail(1) AS x", "List<T>", "Integer"),
    ] {
        assert_static_mismatch(query, expected, kind);
    }
}

/// What the new rows admit or leave to the runtime: an INTEGER widening
/// into a Float slot, NULL, a parameter, a property read, a list
/// element, a DURATION for `sum`/`avg`, and the functions whose input is
/// any value.
#[test]
fn math_aggregate_and_entity_inputs_keep_admitted_and_undecided_arguments() {
    assert_accepted(&[
        "RETURN log(1) AS x",
        "RETURN log(null) AS x",
        "RETURN log($p) AS x",
        "MATCH (n) RETURN log(n.x) AS x",
        "WITH [1, 'a'] AS xs RETURN log(xs[0]) AS x",
        "MATCH (n) RETURN CASE WHEN false THEN log(n.x) ELSE 1 END AS x",
        "RETURN atan2(1, 2.5) AS x, isNaN(1) AS y, ceiling(1) AS z",
        "RETURN round(1.5, 1.5) AS x, round(1.5, 1, 'UP') AS y",
        "RETURN type(null) AS x, last([]) AS y, last(null) AS z",
        "UNWIND [] AS u RETURN sum(duration('P1D')) AS x, avg(duration('P1D')) AS y",
        "UNWIND [] AS u RETURN sum(1) AS x, avg(1.5) AS y, stDev(1) AS z",
        "UNWIND [] AS u RETURN percentileCont(1, 0.5) AS x, percentileDisc(1.5, 1) AS y",
        "RETURN reverse('abc') AS a, reverse([1, 2]) AS b",
        "RETURN size('abc') AS a, size([1, 2]) AS b",
        "RETURN isEmpty('a') AS a, isEmpty([]) AS b, isEmpty({}) AS c",
        "MATCH (n)-[r]->() RETURN keys(n) AS a, keys(r) AS b, keys({}) AS c",
        "RETURN toIntegerOrNull([1]) AS a, toStringOrNull([1]) AS b",
        "UNWIND [] AS u RETURN coalesce('a') AS a, nullIf('a', 1) AS b, valueType('a') AS c",
        "UNWIND [] AS u RETURN collect('a') AS a, count('a') AS b, min('a') AS c, max('a') AS d",
    ]);
}
