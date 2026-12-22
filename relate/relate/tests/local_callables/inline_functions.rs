//! REL8-2977: an expression-bodied local function expands into its call
//! site's expression instead of a `COLLECT { … CALL { … } }` subquery.
//! Every expected value below was first recomputed on the subquery rewrite
//! (the 1.5.0 release), so each test pins that the expansion keeps the
//! rewrite's meaning while dropping its two nested passes.

use relate::Value;

use super::{gated_connection, ints, strings};
use crate::common::plan::{find_node, plan};

/// One statement's single row, every cell rendered.
fn row(c: &mut relate::Connection, query: &str) -> Vec<String> {
    let result = c.query(query).unwrap();
    assert_eq!(result.rows.len(), 1, "{query}");
    result.rows[0].iter().map(ToString::to_string).collect()
}

/// The three spellings of one function `f(x)` with the given body: braced,
/// `=`, and behind a `WITH` clause (which keeps the subquery rewrite).
struct Spellings {
    braced: String,
    expression: String,
    subquery: String,
}

fn spellings(body: &str) -> Spellings {
    Spellings {
        braced: format!("DEFINE FUNCTION f(x) {{ RETURN {body} AS v LIMIT 1 }}"),
        expression: format!("DEFINE FUNCTION f(x) = {body}"),
        subquery: format!("DEFINE FUNCTION f(x) {{ WITH x AS x RETURN {body} AS v LIMIT 1 }}"),
    }
}

/// What each spelling of one body answers over `args` (a list literal): the
/// one rendered row each.
struct Answers {
    braced: Vec<String>,
    expression: Vec<String>,
    subquery: Vec<String>,
}

fn answers(c: &mut relate::Connection, body: &str, args: &str) -> Answers {
    let spelled = spellings(body);
    let mut ask = |define: &str| {
        row(
            c,
            &format!("{define} UNWIND {args} AS a RETURN collect(f(a)) AS r"),
        )
    };
    Answers {
        braced: ask(&spelled.braced),
        expression: ask(&spelled.expression),
        subquery: ask(&spelled.subquery),
    }
}

#[test]
fn a_bound_argument_does_not_capture_the_callers_variables() {
    // The caller's own `x` is the parameter's name: the non-trivial
    // argument `x * 2` is bound under a fresh name, the trivial `x` is
    // substituted, and neither reads the parameter.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(x) = x + 1 UNWIND [10] AS x RETURN f(x * 2) AS a, f(x) AS b",
        ),
        ["21", "11"]
    );
}

#[test]
fn swapped_trivial_arguments_substitute_simultaneously() {
    // `sub(b, a)` replaces `a` by `b` and `b` by `a` in one pass: a
    // sequential replacement would collapse both to the same variable.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION sub(a, b) = a - b WITH 10 AS a, 3 AS b \
             RETURN sub(a, b) AS r, sub(b, a) AS s",
        ),
        ["7", "-7"]
    );
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(x, y) = x * 10 + y WITH 1 AS y, 2 AS x \
             RETURN f(y, x) AS swapped, f(x, y) AS same",
        ),
        ["12", "21"]
    );
}

#[test]
fn each_nontrivial_argument_is_evaluated_once_in_order() {
    // The call-by-value pin across two parameters, each used twice: a
    // duplicated `rand()` would break the pairs, a shared one would make
    // the pairs equal.
    let mut c = gated_connection();
    let result = c
        .query("DEFINE FUNCTION pair(a, b) = [a, a, b, b] RETURN pair(rand(), rand()) AS l")
        .unwrap();
    let Value::List(items) = &result.rows[0][0] else {
        panic!("expected a list, got {:?}", result.rows[0][0]);
    };
    assert_eq!(items[0], items[1], "the first argument is evaluated once");
    assert_eq!(items[2], items[3], "the second argument is evaluated once");
    assert_ne!(items[0], items[2], "the two arguments are separate calls");
}

#[test]
fn a_trivial_argument_is_the_variable_itself() {
    // `rand()` bound by a `WITH` is a variable: substituting it into two
    // uses reads the one bound value.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION twice(a) = a + a WITH rand() AS r RETURN twice(r) = r * 2 AS ok",
        ),
        ["true"]
    );
}

#[test]
fn null_arguments_keep_their_semantics() {
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(x) = coalesce(x, 0) \
             RETURN f(null) AS a, f(null + 1) AS b, f(5) AS c",
        ),
        ["0", "0", "5"]
    );
}

#[test]
fn defaults_and_nontrivial_arguments_mix() {
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION add(a, b = 10) = a + b \
             RETURN add(1) AS a, add(1, 2) AS b, add(1 + 1) AS c",
        ),
        ["11", "3", "12"]
    );
}

#[test]
fn nested_callables_expand_through_each_other() {
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION inc(x) = x + 1 DEFINE FUNCTION inc2(x) = inc(inc(x)) \
             RETURN inc2(5) AS a, inc2(inc2(1)) AS b",
        ),
        ["7", "5"]
    );
}

#[test]
fn bodies_with_other_shapes_keep_the_subquery_rewrite() {
    let mut c = gated_connection();
    // A binder in the body (`reduce`, a comprehension) is outside the
    // inline subset.
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION s(l) = reduce(a = 0, x IN l | a + x) RETURN s([1, 2, 3]) AS r",
        ),
        ["6"]
    );
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(x) = [i IN range(1, x) | i] RETURN f(3) AS r",
        ),
        ["[1, 2, 3]"]
    );
    // An aggregate in the body stays a per-call aggregate.
    let result = c
        .query("DEFINE FUNCTION m(x) = max(x) UNWIND [1, 5, 3] AS i RETURN m(i) AS r")
        .unwrap();
    assert_eq!(ints(&result), [1, 5, 3]);
}

#[test]
fn a_body_variable_that_is_no_parameter_is_still_undefined() {
    // The isolation the subquery shape gave structurally: the body sees
    // its parameters and nothing from the caller's scope.
    let mut c = gated_connection();
    let error = c
        .query("DEFINE FUNCTION h(x) = x + y UNWIND [1] AS y RETURN h(1) AS r")
        .unwrap_err()
        .to_string();
    assert!(error.contains("UndefinedVariable"), "{error}");
}

#[test]
fn labels_properties_and_case_inline() {
    let mut c = gated_connection();
    let result = c
        .query(
            "DEFINE FUNCTION isA(n) = n:Actor \
             CREATE (:Actor {name: 'a'}), (:Film {name: 'f'}) \
             WITH 1 AS z MATCH (n) RETURN n.name AS name, isA(n) AS actor ORDER BY name",
        )
        .unwrap();
    let pairs: Vec<String> = result
        .rows
        .iter()
        .map(|r| format!("{}/{}", r[0], r[1]))
        .collect();
    assert_eq!(pairs, ["'a'/true", "'f'/false"]);

    let result = c
        .query(
            "DEFINE FUNCTION greet(s) = 'hi ' + s \
             MATCH (a:Actor) RETURN greet(a.name) AS g",
        )
        .unwrap();
    assert_eq!(strings(&result), ["hi a"]);

    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(x) = CASE WHEN x > 0 THEN 'pos' ELSE 'non' END \
             RETURN [f(1), f(-1), f(null)] AS r",
        ),
        ["['pos', 'non', 'non']"]
    );
}

#[test]
fn an_inlined_call_spends_no_nested_evaluation_budget() {
    // The subquery rewrite spent two passes per call, so 500 001 calls
    // crossed the 1 000 000-pass budget. The expansion runs no nested
    // pass: 600 000 trivial-argument calls and 600 000 bound-argument
    // calls both stay inside it, for the expression spelling and for the
    // braced `{ RETURN <expr> LIMIT 1 }` spelling that is the same
    // function (ADR-0924).
    let mut c = gated_connection();
    let spelled = spellings("x * 2 + 1");
    for define in [&spelled.expression, &spelled.braced] {
        for (call, expected) in [("f(i)", "360001200000"), ("f(i + 1)", "360002400000")] {
            assert_eq!(
                row(
                    &mut c,
                    &format!("{define} UNWIND range(1, 600000) AS i RETURN sum({call}) AS s"),
                ),
                [expected],
                "{define} {call}"
            );
        }
    }
}

#[test]
fn a_query_body_function_still_spends_the_budget() {
    // A body with a clause besides its `RETURN` keeps the subquery shape:
    // 500 001 calls at two passes each cross the budget (the pin the
    // expansion must not loosen for the shapes it leaves alone).
    let mut c = gated_connection();
    let error = c
        .query(
            "DEFINE FUNCTION f(x) { WITH x AS y RETURN y * 2 + 1 AS v LIMIT 1 } \
             UNWIND range(1, 500001) AS i RETURN sum(f(i)) AS s",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("NestedEvaluationBudgetExceeded"), "{error}");
}

#[test]
fn braced_expression_and_subquery_forms_agree_on_every_value() {
    // The differential pin: one answer per argument across the three
    // spellings, nulls, branches, strings and maps included.
    let mut c = gated_connection();
    for (body, args, expected) in [
        (
            "CASE WHEN x IS NULL THEN -1 WHEN x % 2 = 0 THEN x / 2 ELSE x * 3 + 1 END",
            "[1, 2, null, 7, 10]",
            "[4, 1, -1, 22, 5]",
        ),
        ("toUpper(x) + '!'", "['ab', '']", "['AB!', '!']"),
        ("size(x) + coalesce(null, 1)", "['ab', 'xyz']", "[3, 4]"),
        // `collect` skips the null the second map yields.
        ("x.k + 1", "[{k: 2}, {k: null}]", "[3]"),
    ] {
        let answered = answers(&mut c, body, args);
        assert_eq!(answered.braced, [expected], "{body}");
        assert_eq!(answered.braced, answered.expression, "{body}");
        assert_eq!(answered.braced, answered.subquery, "{body}");
    }
}

#[test]
fn a_braced_body_fails_exactly_as_the_subquery_form_does() {
    let mut c = gated_connection();
    let braced = c
        .query("DEFINE FUNCTION f(x) { RETURN 1 / x AS v LIMIT 1 } RETURN f(0) AS r")
        .unwrap_err()
        .to_string();
    let subquery = c
        .query("DEFINE FUNCTION f(x) { WITH x AS x RETURN 1 / x AS v LIMIT 1 } RETURN f(0) AS r")
        .unwrap_err()
        .to_string();
    assert_eq!(braced, subquery);
}

#[test]
fn a_braced_body_alias_is_not_visible_to_the_caller() {
    // The alias is dropped: it neither captures nor shadows the caller's
    // own `v`.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(x) { RETURN x + 1 AS v LIMIT 1 } UNWIND [10] AS v RETURN f(1) AS r, v",
        ),
        ["2", "10"]
    );
}

#[test]
fn a_braced_body_variable_that_is_no_parameter_is_still_undefined() {
    let mut c = gated_connection();
    let error = c
        .query(
            "DEFINE FUNCTION h(x) { RETURN x + y AS v LIMIT 1 } UNWIND [1] AS y RETURN h(1) AS r",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("UndefinedVariable"), "{error}");
}

#[test]
fn a_braced_body_with_a_typed_parameter_keeps_the_subquery_and_its_type_check() {
    // A declared type needs the typed import of the subquery rewrite
    // (ADR-0917), so the call stays a nested pass: it spends the budget
    // and still refuses a mistyped argument.
    let mut c = gated_connection();
    let error = c
        .query(
            "DEFINE FUNCTION f(x :: INTEGER) { RETURN x * 2 AS v LIMIT 1 } \
             UNWIND range(1, 500001) AS i RETURN sum(f(i)) AS s",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("NestedEvaluationBudgetExceeded"), "{error}");
    let error = c
        .query(
            "DEFINE FUNCTION f(x :: INTEGER) { RETURN x * 2 AS v LIMIT 1 } \
             UNWIND ['a'] AS s RETURN f(s) AS r",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("InvalidArgumentType"), "{error}");
}

#[test]
fn a_braced_aggregate_body_stays_a_per_call_aggregate() {
    let mut c = gated_connection();
    let result = c
        .query("DEFINE FUNCTION m(x) { RETURN max(x) AS v } UNWIND [1, 5, 3] AS i RETURN m(i) AS r")
        .unwrap();
    assert_eq!(ints(&result), [1, 5, 3]);
}

#[test]
fn an_unused_or_skipped_argument_is_still_evaluated() {
    // Call-by-value: the subquery shape evaluated every argument up front,
    // so a failing property read or an undefined variable is an error even
    // when the body never reads the parameter or skips it under a CASE.
    let mut c = gated_connection();
    for (query, class) in [
        (
            "DEFINE FUNCTION f(a) = 1 WITH 5 AS x RETURN f(x.y) AS r",
            "InvalidArgumentType",
        ),
        (
            "DEFINE FUNCTION f(a) = CASE WHEN false THEN a ELSE 1 END \
             WITH 5 AS x RETURN f(x.y) AS r",
            "InvalidArgumentType",
        ),
        (
            "DEFINE FUNCTION f(a) = false AND a RETURN f(missing) AS r",
            "UndefinedVariable",
        ),
        (
            "DEFINE FUNCTION f(a) = 1 RETURN f(missing) AS r",
            "UndefinedVariable",
        ),
    ] {
        let error = c.query(query).unwrap_err().to_string();
        assert!(error.contains(class), "{query}: {error}");
    }
}

#[test]
fn a_binder_never_captures_a_caller_variable_of_its_own_name() {
    // `_lc1` is a legal user identifier; the fresh binder must not be the
    // one a later argument reads.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(a, b) = a + b WITH 5 AS _lc1 RETURN f(1 + 1, _lc1 + 1) AS r",
        ),
        ["8"]
    );
}

#[test]
fn a_long_string_argument_is_bound_once_not_cloned_per_use() {
    // The clone budget charges the body, not the argument, so a large
    // literal duplicated into every use would escape it.
    let mut c = gated_connection();
    let big = "x".repeat(10_000);
    let result = c
        .query(&format!(
            "DEFINE FUNCTION f(s) = size(s) + size(s) + size(s) RETURN f('{big}') AS r"
        ))
        .unwrap();
    assert_eq!(ints(&result), [30000]);
}

#[test]
fn a_substituted_argument_is_charged_to_the_expansion_budget() {
    // One deep property chain copied into a thousand uses is 200k cloned
    // nodes: the body's own weight alone (about a thousand) would never
    // cross the 100k budget.
    let mut c = gated_connection();
    let body = vec!["a"; 1000].join(", ");
    let chain = ".a".repeat(200);
    let error = c
        .query(&format!(
            "DEFINE FUNCTION f(a) = [{body}] WITH {{a: 1}} AS x RETURN f(x{chain}) AS r"
        ))
        .unwrap_err()
        .to_string();
    assert!(error.contains("cloned nodes"), "{error}");
}

#[test]
fn many_bound_arguments_fall_back_to_the_subquery_rewrite() {
    // Each bound argument nests one comprehension, so past the cap the call
    // keeps the flat subquery shape: still correct, and it spends the two
    // budget ticks per call an inlined call does not.
    let mut c = gated_connection();
    let params: Vec<String> = (0..40).map(|i| format!("p{i}")).collect();
    let args: Vec<String> = (0..40).map(|i| format!("i + {i}")).collect();
    let define = format!("DEFINE FUNCTION f({}) = p0 + p39 ", params.join(", "));
    let call = format!("RETURN f({}) AS r", args.join(", "));
    assert_eq!(
        row(&mut c, &format!("{define}UNWIND [1] AS i {call}")),
        ["41"]
    );
    let error = c
        .query(&format!("{define}UNWIND range(1, 500001) AS i {call}"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("NestedEvaluationBudgetExceeded"), "{error}");
}

#[test]
fn a_static_label_argument_still_inlines() {
    // The subquery rewrite spends two budget ticks per call, so 500 001
    // calls would cross the budget; an inlined call spends none.
    let mut c = gated_connection();
    c.query("CREATE (:Actor {name: 'a'})").unwrap();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION isa(b) = b MATCH (n:Actor) UNWIND range(1, 500001) AS i \
             RETURN sum(CASE WHEN isa(n:Actor) THEN 1 ELSE 0 END) AS r",
        ),
        ["500001"]
    );
}

#[test]
fn a_map_projection_argument_is_not_captured_by_a_binder() {
    // `m{_lc1}` reads the caller's `_lc1` by name, outside the expression
    // edges. Under a fresh binder of that name it would silently read the
    // first argument (4); the argument keeps the subquery rewrite, which
    // meets the caller's `_lc1` with the loud duplicate-name error.
    let mut c = gated_connection();
    let error = c
        .query(
            "DEFINE FUNCTION f(a, b) = a + b._lc1 \
             WITH 5 AS _lc1, {x: 1} AS m RETURN f(1 + 1, m{_lc1}) AS r",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("VariableShadowing"), "{error}");
}

#[test]
fn an_aggregate_argument_does_not_regroup_the_outer_projection() {
    // Bound by a comprehension, `sum(x)` would become an aggregate item of
    // the enclosing RETURN and collapse three rows into one. The call keeps
    // the subquery rewrite, where the aggregate stays inside.
    let mut c = gated_connection();
    let result = c
        .query("DEFINE FUNCTION f(a) = a + 1 UNWIND [1, 2, 3] AS x RETURN f(sum(x)) AS r")
        .unwrap();
    assert_eq!(ints(&result), [2, 3, 4]);
}

#[test]
fn arguments_fail_in_call_order_when_substituted_and_bound_mix() {
    // `x.y` is fallible and trivial, `1 / (x * 0)` is bound: the call-order
    // failure is the property read's, so it is bound too instead of being
    // evaluated inside the body after the bound argument.
    let mut c = gated_connection();
    let error = c
        .query("DEFINE FUNCTION f(a, b) = a + b UNWIND [5, {y: 1}] AS x RETURN f(x.y, 1 / (x * 0)) AS r")
        .unwrap_err()
        .to_string();
    assert!(error.contains("InvalidArgumentType"), "{error}");
}

#[test]
fn an_argument_with_a_subquery_keeps_the_subquery_rewrite() {
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            "DEFINE FUNCTION f(a) = a + 1 RETURN f(COUNT { UNWIND [1, 2, 3] AS i RETURN i }) AS r",
        ),
        ["4"]
    );
}

/// The plan an `EXPLAIN` stamps, as one comparable string.
fn explained(c: &mut relate::Connection, query: &str) -> String {
    let result = c.query(&format!("EXPLAIN {query}")).unwrap();
    plan(&result).to_value().to_string()
}

#[test]
fn a_call_in_a_predicate_plans_like_the_written_expression() {
    // The plan-shape rule: the base query and its syntactic
    // perturbations (clause WHERE, inline WHERE, mirrored comparison,
    // `$param` operand) plan exactly as the hand-written expression, and
    // no `CallSubquery` stands in the plan. The subquery rewrite already
    // planned the same operators (the call hid inside the filter), so
    // this is a pin that the expansion never regresses the shape, not a
    // test the expansion alone passes; the cost difference is the
    // evaluation, measured in the PR.
    let mut c = gated_connection();
    c.query("CREATE (:P {x: 1}), (:P {x: 5}), (:P {x: 9})")
        .unwrap();
    let def = "DEFINE FUNCTION dbl(v) = v * 2 ";
    let perturbations = [
        (
            "MATCH (n:P) WHERE dbl(n.x) > 8 RETURN n.x",
            "MATCH (n:P) WHERE n.x * 2 > 8 RETURN n.x",
        ),
        (
            "MATCH (n:P WHERE dbl(n.x) > 8) RETURN n.x",
            "MATCH (n:P WHERE n.x * 2 > 8) RETURN n.x",
        ),
        (
            "MATCH (n:P) WHERE 8 < dbl(n.x) RETURN n.x",
            "MATCH (n:P) WHERE 8 < n.x * 2 RETURN n.x",
        ),
        (
            "MATCH (n:P) WHERE dbl(n.x) > $k RETURN n.x",
            "MATCH (n:P) WHERE n.x * 2 > $k RETURN n.x",
        ),
    ];
    for (called, written) in perturbations {
        let with_call = explained(&mut c, &format!("{def}{called}"));
        let handwritten = explained(&mut c, written);
        assert_eq!(
            with_call, handwritten,
            "`{called}` must plan as `{written}`"
        );
        let result = c.query(&format!("EXPLAIN {def}{called}")).unwrap();
        assert!(
            find_node(plan(&result), "CallSubquery").is_none(),
            "`{called}` leaves no CallSubquery in the plan"
        );
    }
    // And the answers agree with the written predicate.
    let result = c
        .query(&format!(
            "{def}MATCH (n:P) WHERE dbl(n.x) > 8 RETURN n.x ORDER BY n.x"
        ))
        .unwrap();
    assert_eq!(ints(&result), [5, 9]);
}

/// A helper whose body is not inlinable (`reduce` binds), so a function that
/// calls it has a subquery in its resolved body.
const TRIANGLE: &str = "DEFINE FUNCTION tri(n) = reduce(a = 0, i IN range(1, n) | a + i)";

#[test]
fn a_function_that_calls_a_non_inlinable_helper_still_inlines() {
    // ADR-0925: the helper is a subquery, but only the call that reaches it
    // pays for one. The branch below is never taken, so 1 100 000 calls
    // spend no nested-evaluation budget (a body resolved at definition kept
    // the subquery and the whole function stayed at two ticks per call).
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            &format!(
                "{TRIANGLE} \
                 DEFINE FUNCTION f(x) = CASE WHEN x < 0 THEN tri(x) ELSE x + 1 END \
                 UNWIND range(1, 1100000) AS i RETURN sum(f(i)) AS s"
            ),
        ),
        ["605001650000"]
    );
}

#[test]
fn a_function_over_a_non_inlinable_helper_agrees_with_the_subquery_form() {
    // The differential pin: the written body expanded at the call site,
    // and the same body behind a `WITH` clause (which keeps the subquery
    // rewrite), answer every argument alike, the helper's branch, nulls and
    // a computed argument included.
    let mut c = gated_connection();
    let body = "CASE WHEN x IS NULL THEN -1 WHEN x > 5 THEN tri(x) + tri(x - 5) ELSE x END";
    let spelled = spellings(body);
    let (expression, subquery) = (spelled.expression, spelled.subquery);
    for call in ["f(a)", "f(a + 1)", "f(coalesce(a, 0) * 2)"] {
        let run = |c: &mut relate::Connection, define: &str| {
            row(
                c,
                &format!(
                    "{TRIANGLE} {define} UNWIND [1, null, 5, 6, 40] AS a RETURN collect({call}) AS r"
                ),
            )
        };
        let inlined = run(&mut c, &expression);
        assert_eq!(inlined, run(&mut c, &subquery), "{call}");
    }
    assert_eq!(
        row(
            &mut c,
            &format!(
                "{TRIANGLE} {expression} UNWIND [1, null, 5, 6, 40] AS a RETURN collect(f(a)) AS r"
            ),
        ),
        ["[1, -1, 5, 22, 1450]"]
    );
}

#[test]
fn a_body_resolves_against_the_definitions_visible_where_it_was_written() {
    // `f` calls the built-in `size`; a local `size` defined after `f` does
    // not change what `f` means, whether or not `f` takes the call-site
    // expansion.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            &format!(
                "{TRIANGLE} \
                 DEFINE FUNCTION f(l) = CASE WHEN size(l) > 100 THEN tri(size(l)) ELSE size(l) END \
                 DEFINE FUNCTION size(x) {{ WITH x AS y RETURN 7 LIMIT 1 }} \
                 RETURN f([1, 2, 3]) AS r"
            ),
        ),
        ["3"]
    );
}

#[test]
fn a_call_site_variable_is_not_captured_by_an_expanded_helper_call() {
    // The helper call inside the expanded body reads only the fresh names
    // the arguments are bound to, never the caller's own `n` or `i`.
    let mut c = gated_connection();
    assert_eq!(
        row(
            &mut c,
            &format!(
                "{TRIANGLE} DEFINE FUNCTION f(n) = CASE WHEN n > 3 THEN tri(n) ELSE n END \
                 UNWIND [4] AS i WITH i, i AS n RETURN f(n + 1) AS r, f(n) AS s, n, i"
            ),
        ),
        ["15", "10", "4", "4"]
    );
}

#[test]
fn a_chained_bomb_over_a_non_inlinable_helper_hits_the_expansion_budget() {
    // Each level calls the one below twice, so a chain over a helper that
    // is not inlinable compounds exponentially in the clones its call
    // sites make, whichever expansion a level takes. The per-unit budget
    // answers with the authored error, not a hang or an OOM.
    let mut definitions = String::from(TRIANGLE);
    definitions.push_str(" DEFINE FUNCTION f0(x) = tri(x)");
    for level in 1..30 {
        definitions.push_str(&format!(
            " DEFINE FUNCTION f{level}(x) = f{}(x) + f{}(x)",
            level - 1,
            level - 1
        ));
    }
    let mut c = gated_connection();
    let error = c
        .query(&format!("{definitions} RETURN f29(1) AS r"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("expansion exceeds"), "{error}");
}
