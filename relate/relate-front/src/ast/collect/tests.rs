//! The collect module's tests, offloaded by the file-size gate: the
//! scope pairs and the walker's reach pins.

use super::super::tree::tests::return_expr_of;
use super::*;
use crate::agg::contains_aggregation;

fn dynamic_key_property(key: Expr) -> Expr {
    Expr::unspanned(ExprKind::Property(Box::new(
        relate_parser::PropertyAccess {
            expr: Expr::unspanned(ExprKind::Variable(SmallName::from_name("n"))),
            key: relate_parser::PropertyKey::Dynamic(key),
        },
    )))
}

#[test]
fn collect_expr_variables_matches_historical_reach() {
    // The walker-based collector must visit exactly the node set the
    // hand-rolled recursion did.
    let collected = |query: &str| {
        let e = return_expr_of(query);
        let mut vars = IdentHashSet::default();
        collect_expr_variables(&e, &mut vars);
        vars
    };
    // Plain combinators are descended into.
    let vars = collected("RETURN a.prop + (b IN [c]) AND CASE WHEN d THEN e ELSE f END");
    for v in ["a", "b", "c", "d", "e", "f"] {
        assert!(vars.contains(&SmallName::from(v)), "missing `{v}`");
    }
    // Scope-introducing constructs are NOT descended into at all — not
    // even their list expressions (historical semantics).
    let vars = collected("RETURN [x IN n.list | x + q]");
    assert!(vars.is_empty(), "comprehension leaked: {vars:?}");
    let vars = collected("RETURN reduce(s = i, y IN m.list | s + y)");
    assert!(vars.is_empty(), "reduce leaked: {vars:?}");
    // CIP-214: the bare distance-metric keyword is not a variable.
    let vars = collected("RETURN vector_distance(v1, v2, EUCLIDEAN)");
    assert!(vars.contains(&SmallName::from("v1")) && vars.contains(&SmallName::from("v2")));
    assert!(
        !vars.contains(&SmallName::from("EUCLIDEAN")),
        "metric keyword collected"
    );
    // A dynamic property KEY (`n[<expr>]`) is not descended into; the
    // value side is. (Only SET/REMOVE targets parse key_expr, so build
    // the node directly.)
    let e = dynamic_key_property(Expr::unspanned(ExprKind::Variable(SmallName::from_name(
        "k",
    ))));
    let mut vars = IdentHashSet::default();
    collect_expr_variables(&e, &mut vars);
    assert!(vars.contains(&SmallName::from("n")));
    assert!(
        !vars.contains(&SmallName::from("k")),
        "dynamic property key collected"
    );
}

#[test]
fn a_map_comprehension_source_is_the_only_outer_read() {
    let e = return_expr_of("RETURN { x IN src WHERE x = w | x: x + z }");
    let mut vars = IdentHashSet::default();
    collect_expr_variables(&e, &mut vars);
    assert_eq!(vars.len(), 1, "map comprehension leaked: {vars:?}");
    assert!(vars.contains(&SmallName::from("src")));
}

#[test]
fn contains_aggregation_matches_historical_reach() {
    // The walker-based check must look through exactly the combinators
    // the hand-rolled recursion did: function args, binary/unary/
    // comparison operands, parens, property values — and nothing else.
    assert!(contains_aggregation(&return_expr_of("RETURN count(*)")));
    assert!(contains_aggregation(&return_expr_of("RETURN 1 + count(*)")));
    assert!(contains_aggregation(&return_expr_of(
        "RETURN abs((sum(x)))"
    )));
    assert!(contains_aggregation(&return_expr_of(
        "RETURN n.p < max(m.q)"
    )));
    // Aggregates inside a list literal, CASE arm, IN operand or
    // comprehension are NOT "contained" (historical verdict); a
    // subscript/slice *index or bound* is not walked either, but the
    // postfix *base* is.
    assert!(!contains_aggregation(&return_expr_of("RETURN [count(*)]")));
    assert!(!contains_aggregation(&return_expr_of(
        "RETURN CASE WHEN true THEN count(*) ELSE 0 END"
    )));
    assert!(!contains_aggregation(&return_expr_of("RETURN n[count(*)]")));
    assert!(!contains_aggregation(&return_expr_of(
        "RETURN 1 IN [count(*)]"
    )));
    assert!(!contains_aggregation(&return_expr_of(
        "RETURN [x IN [1] | count(*)]"
    )));
    // Aggregates in the postfix base of a subscript or slice ARE
    // "contained" (the walker descends into the base, not the
    // index/bounds).
    assert!(contains_aggregation(&return_expr_of(
        "RETURN collect(x)[..1]"
    )));
    assert!(contains_aggregation(&return_expr_of(
        "RETURN collect(x)[0]"
    )));
    // Nor one hiding in a dynamic property key.
    let e = dynamic_key_property(Expr::unspanned(ExprKind::CountStar));
    assert!(!contains_aggregation(&e));
}

#[test]
fn an_unbound_variable_in_a_short_circuited_operand_fails_the_scope_check() {
    // The scope check resolves every operand of a boolean connective —
    // including the operand the lowering's constant fold later discards
    // (`x OR true`, `x AND false`): the reference engine (2026.11)
    // reports the unbound name at compile time, both operand orders and
    // both connectives, and a parenthesized dead side is checked exactly
    // like the bare spelling.
    let err = |query: &str| {
        check_expr_vars_defined(&return_expr_of(query), &IdentHashSet::default())
            .unwrap_err()
            .to_string()
    };
    for query in [
        "RETURN true OR zz9.name = 1 AS x",
        "RETURN zz9.name = 1 OR true AS x",
        "RETURN false AND zz9.name = 1 AS x",
        "RETURN zz9.name = 1 AND false AS x",
        "RETURN true OR (zz9.name = 1) AS x",
    ] {
        let error = err(query);
        assert!(
            error.contains("UndefinedVariable: variable 'zz9' not defined"),
            "{query}: {error}"
        );
    }
    // The bound spelling passes: only the resolution gap closes, the
    // fold keeps its optimization.
    let mut bound = IdentHashSet::default();
    bound.insert(SmallName::from_name("n"));
    for query in [
        "RETURN n.x IS NULL OR true AS x",
        "RETURN n.x = 1 AND false AS x",
    ] {
        check_expr_vars_defined(&return_expr_of(query), &bound)
            .unwrap_or_else(|e| panic!("{query}: {e}"));
    }
}

#[test]
fn expr_mentions_variable_sees_reads_through_bodies() {
    // The whole-tree reach: a correlated read inside a subquery or
    // comprehension body is a mention (the score-half classification
    // reads it that way), while the scope collector's lexical-identity
    // exclusions stay excluded.
    let mentions = |query: &str, name: &str| {
        let e = return_expr_of(query);
        expr_mentions_variable(&e, &SmallName::from(name))
    };
    // A read inside an EXISTS body is a mention.
    assert!(mentions(
        "RETURN EXISTS { MATCH (q) WHERE q.rank < score }",
        "score"
    ));
    // A read inside a comprehension's filter and projection is a mention.
    assert!(mentions(
        "RETURN [x IN n.list WHERE score > 5 | x]",
        "score"
    ));
    assert!(mentions("RETURN [x IN n.list | x + score]", "score"));
    // The source and initializer are evaluated outside the binder's
    // scope: they still read the outer name.
    assert!(mentions("RETURN any(s IN [s] WHERE s > 0)", "s"));
    assert!(mentions("RETURN reduce(s = s, x IN [1] | s + x)", "s"));
    assert!(mentions("RETURN [s IN s | 1]", "s"));
    // A body where a binder of the same name is local reads the binder,
    // for every construct that binds.
    assert!(!mentions("RETURN any(s IN [1] WHERE s > 0)", "s"));
    assert!(!mentions("RETURN [s IN [1] | s]", "s"));
    assert!(!mentions("RETURN [s IN [1] WHERE s > 0 | 1]", "s"));
    assert!(!mentions("RETURN reduce(s = 0, x IN [1] | s + x)", "s"));
    assert!(!mentions("RETURN reduce(a = 0, s IN [1] | a + s)", "s"));
    assert!(!mentions("RETURN {k: [s IN [1] | s]}", "s"));
    // A binder of another name shadows nothing.
    assert!(mentions("RETURN any(x IN [1] WHERE x > s)", "s"));
    // A bare map selector reads the name (`n{s}` is `n{s: s}`); a property
    // selector, `.*`, and an explicit entry's key do not — only the
    // entry's value expression does — and a local binder hides the bare
    // selector too.
    assert!(mentions("RETURN n{s}", "s"));
    assert!(mentions("RETURN n{s}.s", "s"));
    assert!(mentions("RETURN n{s: s}", "s"));
    assert!(!mentions("RETURN n{s: 1}", "s"));
    assert!(!mentions("RETURN n{.s}", "s"));
    assert!(!mentions("RETURN n{.*}", "s"));
    assert!(!mentions("RETURN [s IN [1] | n{s}]", "s"));
    // A plain scope read is a mention (unchanged from the scope reach).
    assert!(mentions("RETURN a.prop + score", "score"));
    // No mention: a body that never reads the name.
    assert!(!mentions(
        "RETURN EXISTS { MATCH (q) WHERE q.rank < 5 }",
        "score"
    ));
    // CIP-214: the bare distance-metric keyword is not a variable read.
    assert!(!mentions(
        "RETURN vector_distance(v1, v2, EUCLIDEAN)",
        "EUCLIDEAN"
    ));
}
