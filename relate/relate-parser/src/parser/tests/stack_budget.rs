use super::*;
use crate::lexer::ParseOptions;
use crate::stack_budget::{BODY_WEIGHT, EXPR_WEIGHT, WASM_BUDGET_UNITS};
use relate_test_support::run_with_big_stack;

// ---- The joint host-stack budget (ADR-0982) ----

pub(super) fn budgeted() -> ParseOptions {
    ParseOptions {
        stack_budget: Some(WASM_BUDGET_UNITS),
        ..ParseOptions::default()
    }
}

fn parens(n: usize) -> String {
    format!("RETURN {}1{}", "(".repeat(n), ")".repeat(n))
}

fn exists(n: usize) -> String {
    format!("RETURN {}1{}", "EXISTS { RETURN ".repeat(n), " }".repeat(n))
}

fn foreach(n: usize) -> String {
    format!(
        "{}CREATE (:A){}",
        "FOREACH (x IN [1] | ".repeat(n),
        ")".repeat(n)
    )
}

/// The one assertion of "this is the host-stack budget's refusal", by its
/// typed marker; the wording is pinned by one test alone.
pub(super) fn assert_budget_refusal(error: &crate::error::ParseError, what: &str) {
    assert_eq!(
        error.limit,
        Some(crate::error::ParseLimit::StackBudget),
        "{what}: {}",
        error.message
    );
}

fn refusal(query: &str) -> crate::error::ParseError {
    parse_with_options(query, budgeted()).expect_err("the budget refuses")
}

#[test]
fn without_a_budget_the_adr_0257_cap_alone_applies() {
    let open = ParseOptions {
        stack_budget: None,
        ..ParseOptions::default()
    };
    run_with_big_stack(move || {
        parse_with_options(&parens(499), open).expect("499 parentheses parse");
        parse_with_options(&exists(250), open).expect("250 nested EXISTS parse");
    });
}

#[test]
fn a_nest_within_the_budget_parses() {
    let levels = (WASM_BUDGET_UNITS / (2 * EXPR_WEIGHT)) as usize;
    parse_with_options(&parens(levels), budgeted()).expect("half the budget of parentheses");
    let bodies = (WASM_BUDGET_UNITS / (2 * BODY_WEIGHT)) as usize;
    parse_with_options(&foreach(bodies), budgeted()).expect("half the budget of FOREACH bodies");
    parse_with_options(&exists(bodies / 2), budgeted()).expect("a modest EXISTS nest");
}

#[test]
fn the_refusal_wording_is_pinned_here_alone() {
    // The one test that pins the text; every other refusal assertion is the
    // typed marker, and `shapes()` owns the per-construct sweep.
    let error = run_with_big_stack(|| refusal(&parens(499)));
    assert_budget_refusal(&error, "a 499-level nest");
    assert_eq!(
        error.message,
        "maximum nesting depth exceeded: this statement's nesting spends the host stack budget of this build"
    );
}

#[test]
fn the_budget_is_joint_across_construct_kinds() {
    // Each kind fits on its own at three quarters of the budget; together
    // they pass it.
    let expressions = (WASM_BUDGET_UNITS * 3 / (4 * EXPR_WEIGHT)) as usize;
    let bodies = (WASM_BUDGET_UNITS * 3 / (4 * BODY_WEIGHT)) as usize;
    let nest = |bodies: usize, expressions: usize| {
        format!(
            "{}CREATE (:A {{p: {}1{}}}){}",
            "FOREACH (x IN [1] | ".repeat(bodies),
            "(".repeat(expressions),
            ")".repeat(expressions),
            ")".repeat(bodies)
        )
    };
    run_with_big_stack(move || {
        parse_with_options(&nest(bodies, 1), budgeted()).expect("bodies alone fit");
        parse_with_options(&nest(0, expressions), budgeted()).expect("expressions alone fit");
        let error = parse_with_options(&nest(bodies, expressions), budgeted())
            .expect_err("together they pass the budget");
        assert_budget_refusal(&error, "bodies plus expressions");
    });
}

#[test]
fn an_interpolation_embed_spends_the_enclosing_budget() {
    // An embed is sub-parsed by a fresh parser whose counters start at zero;
    // the budget already spent must carry in, or nested embeds escape it.
    // A budget of fifteen expression levels.
    let options = ParseOptions {
        stack_budget: Some(15 * EXPR_WEIGHT),
        ..ParseOptions::default()
    };
    let embed = |depth: usize| {
        format!(
            "RETURN s\"{{{}1{}}}\"",
            "(".repeat(depth),
            ")".repeat(depth)
        )
    };
    parse_with_options(&embed(2), options).expect("a shallow embed fits");
    // 20 levels are past fifteen even with nothing spent outside the embed.
    let refused = parse_with_options(&embed(20), options).expect_err("the embed pays the budget");
    assert_budget_refusal(&refused, "an over-budget embed");
    // 10 levels fit alone; behind 5 enclosing parentheses the embed's levels
    // pass the fifteen together.
    let nested = format!(
        "RETURN {}s\"{{{}1{}}}\"{}",
        "(".repeat(5),
        "(".repeat(10),
        ")".repeat(10),
        ")".repeat(5)
    );
    let error = parse_with_options(&nested, options).expect_err("spent budget carries in");
    assert_budget_refusal(&error, "spent budget in an embed");
}

/// Statement builders over a nest depth, one per construct kind, each with
/// a variant that puts the nest where a lookahead probe parses it.
type Shape = Box<dyn Fn(usize) -> String>;

fn shapes() -> Vec<(&'static str, Shape)> {
    let r = |s: &str, n: usize| s.repeat(n);
    vec![
        ("paren", Box::new(parens)),
        (
            "paren in a node-pattern probe",
            Box::new(move |n| {
                format!("RETURN [(n:L {{p: {}1{}}})-->() | 1]", r("(", n), r(")", n))
            }),
        ),
        (
            "paren in a path-comprehension probe",
            Box::new(move |n| {
                format!(
                    "RETURN [p = (n:L {{q: {}1{}}})-->() | 1]",
                    r("(", n),
                    r(")", n)
                )
            }),
        ),
        (
            "paren in an interpolation embed",
            Box::new(move |n| format!("RETURN s\"{{{}1{}}}\"", r("(", n), r(")", n))),
        ),
        ("exists", Box::new(exists)),
        (
            "count",
            Box::new(move |n| format!("RETURN {}1{}", r("COUNT { RETURN ", n), r(" }", n))),
        ),
        (
            "collect",
            Box::new(move |n| format!("RETURN {}1{}", r("COLLECT { RETURN ", n), r(" }", n))),
        ),
        (
            "call",
            Box::new(move |n| format!("{}RETURN 1 AS x{} RETURN x", r("CALL { ", n), r(" }", n))),
        ),
        ("foreach", Box::new(foreach)),
    ]
}

#[test]
fn the_first_refused_depth_of_every_construct_is_the_budget_refusal_never_a_syntax_error() {
    run_with_big_stack(|| {
        for (name, shape) in shapes() {
            let first_refused = (1..=499)
                .find(|&n| parse_with_options(&shape(n), budgeted()).is_err())
                .unwrap_or_else(|| panic!("{name}: the budget refuses before depth 500"));
            assert!(first_refused > 8, "{name}: refused at {first_refused}");
            // The one level past the last accepted depth, and a deeper one:
            // both are the budget's own nesting error.
            for depth in [first_refused, first_refused + 20] {
                let error =
                    parse_with_options(&shape(depth), budgeted()).expect_err("past the budget");
                assert_budget_refusal(&error, &format!("{name} at {depth}"));
            }
        }
    });
}
