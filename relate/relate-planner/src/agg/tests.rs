//! The agg module's tests (split out of `agg.rs`, LABS-311 size gate):
//! the grouping-key and star/discipline batteries live here; the
//! atomic-leaf classification's own pins moved to
//! [`leaf_classification`] when this file crossed the size gate again.
mod leaf_classification;
mod subquery;

use super::subclause::{
    check_aggregating_subclause, check_post_projection_leaves, is_projected_item, SubclauseScope,
};
use super::*;

/// `check_agg_projections_scoped` under implicit grouping — the fixed
/// scope every no-key case hands it. Hoisted from (and shared with) the
/// sibling [`leaf_classification`] battery, whose `use super::*` reads
/// them too, so every call site in the module is one call, never the
/// three constant arguments spelled by hand.
fn implicit(items: &[Projection]) -> Result<()> {
    check_agg_projections_scoped(
        items,
        None,
        &Imports::new(),
        &Default::default(),
        &ValueFacts::default(),
    )
}

/// [`implicit`]'s key-taking sibling: the same fixed imports and scope
/// under an explicit key list.
fn grouped_by(items: &[Projection], keys: &[Expr]) -> Result<()> {
    check_agg_projections_scoped(
        items,
        Some(keys),
        &Imports::new(),
        &Default::default(),
        &ValueFacts::default(),
    )
}

/// [`grouped_by`] over a live scope's name set — the star rules whose
/// answer the scope's contents decide.
fn grouped_in_scope(
    items: &[Projection],
    keys: &[Expr],
    outer: &crate::binding::Env,
) -> Result<()> {
    check_agg_projections_scoped(
        items,
        Some(keys),
        &Imports::new(),
        outer,
        &ValueFacts::default(),
    )
}
/// Every scope-name test entry: the aggregation checks read only the
/// environment's keys, so any binding kind serves.
fn scope_binding(name: &str) -> (String, crate::binding::Binding) {
    (name.to_string(), crate::binding::Binding::Value)
}

fn var(name: &str) -> Expr {
    Expr::Variable(name.into())
}

fn prop(name: &str, key: &str) -> Expr {
    Expr::Property {
        key_id: Default::default(),
        expr: Box::new(var(name)),
        key: key.into(),
    }
}

fn dyn_prop(base: Expr, key: Expr) -> Expr {
    Expr::DynamicProperty {
        expr: Box::new(base),
        key: Box::new(key),
    }
}

/// One constructor for the comprehension literals these tests build —
/// the ident is the `x` element and the projection returns it, so a
/// case differs only in its list and predicate.
fn list_comp(list: Expr, predicate: Option<Expr>) -> Expr {
    Expr::ListComp {
        ident: "x".into(),
        list: Box::new(list),
        predicate: predicate.map(Box::new),
        projection: Box::new(var("x")),
    }
}

/// One constructor for a function call — the `Expr::Function` literal
/// exists once, here (the shape every function, scalar or aggregate,
/// lowers to; the temporal and point constructors among them).
fn scalar_call(name: &str, args: &[Expr]) -> Expr {
    Expr::Function {
        name: name.into(),
        distinct: false,
        args: args.to_vec(),
    }
}

/// One constructor for a single-argument aggregate call — the
/// aggregate-named helpers' base, delegating to [`scalar_call`] so the
/// function-call literal is built in one place.
fn agg_fn(name: &str, arg: Expr) -> Expr {
    scalar_call(name, &[arg])
}

fn collect(arg: Expr) -> Expr {
    agg_fn("collect", arg)
}

fn max(arg: Expr) -> Expr {
    agg_fn("max", arg)
}

/// One map-literal constructor: entries in written order, the parser's
/// `Expr::Map` shape.
fn map_expr(entries: &[(&str, Expr)]) -> Expr {
    Expr::Map(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

/// The one binary-expression constructor the arithmetic and comparison
/// helpers below delegate to.
fn binary(op: relate_ir::BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn plus(left: Expr, right: Expr) -> Expr {
    binary(relate_ir::BinaryOp::Add, left, right)
}

/// One query-parameter reference (`$name`).
fn param(name: &str) -> Expr {
    Expr::Parameter(name.into())
}

fn item_as(expr: Expr, alias: &str) -> Projection {
    Projection {
        expr,
        alias: Some(alias.into()),
        source_text: None,
    }
}

fn item(expr: Expr) -> Projection {
    item_as(expr, "xs")
}

// GroupByAcceptance [21]/[33]/[35]/[36]/[41]/[42]: a non-aggregating
// item of an explicit-key projection follows the same grouping-key
// discipline as an aggregating one.
#[test]
fn non_aggregating_items_must_be_grouping_keys() {
    let items = || vec![item(var("a")), item(var("b")), item(collect(var("c")))];
    // `GROUP BY a` leaves `b` uncovered.
    let err = grouped_by(&items(), &[var("a")]).unwrap_err();
    assert!(err.to_string().contains("`b`"), "got: {err}");
    // `GROUP BY a, b` covers every non-aggregating item.
    grouped_by(&items(), &[var("a"), var("b")]).unwrap();
    // `GROUP BY ()` has no keys, so every non-constant item is rejected.
    let err = grouped_by(&items(), &[]).unwrap_err();
    assert!(err.to_string().contains("`a`"), "got: {err}");
}

// [33]: a complex key is recognized verbatim, never decomposed further;
// a property of a bare-variable key may be composed ([22]/[23]).
#[test]
fn keys_are_recognized_verbatim_or_through_a_bare_variable() {
    let complex = || vec![item(plus(plus(var("b"), Expr::Int(1)), Expr::Int(1)))];
    let key = plus(var("b"), Expr::Int(1));
    let err = grouped_by(&complex(), std::slice::from_ref(&key)).unwrap_err();
    assert!(err.to_string().contains("`b`"), "got: {err}");
    // Verbatim the key is fine.
    grouped_by(&[item(key.clone())], std::slice::from_ref(&key)).unwrap();
    // A property of a bare key is fine; a property of a complex key's
    // variable is not ([68]/[70]-style).
    grouped_by(&[item(plus(prop("a", "p"), Expr::Int(1)))], &[var("a")]).unwrap();
    let err = grouped_by(
        &[item(prop("a", "q"))],
        &[plus(prop("a", "p"), Expr::Int(0))],
    )
    .unwrap_err();
    assert!(err.to_string().contains("`a`"), "got: {err}");
}

// GroupByAcceptance [20]/[68]/[70]/[91]/[92]: an aggregating projection's
// non-aggregating ORDER BY / WHERE leaves must be keys or projected
// names; exactly a key is fine, a property of a bare key is fine, and an
// implicit-grouping complex key stays referable as a sub-expression.
#[test]
fn post_projection_leaves_follow_the_grouping_keys() {
    let items = vec![item(prop("a", "p")), item(collect(var("c")))];
    let key = prop("a", "p");
    let outer: crate::binding::Env = ["a", "c"].into_iter().map(scope_binding).collect();
    let check = |items: &[Projection], expr: &Expr, keys: Option<&[Expr]>| {
        let imports = Imports::new();
        let scope = SubclauseScope::new(items, keys, false, &imports, &outer);
        check_post_projection_leaves(&scope, expr, "ORDER BY")
    };
    // Exact key and alias-free accepted; another property rejected.
    check(&items, &prop("a", "p"), Some(std::slice::from_ref(&key))).unwrap();
    let err = check(&items, &prop("a", "q"), Some(std::slice::from_ref(&key))).unwrap_err();
    assert!(err.to_string().contains("ORDER BY"), "got: {err}");
    // A comprehension over the key is still the key's own value ([86]).
    let comp = list_comp(key.clone(), None);
    check(&items, &comp, Some(std::slice::from_ref(&key))).unwrap();
    // Under implicit grouping the complex key is recognized as a
    // sub-expression ([67]/[69]); with an explicit key list, verbatim the
    // complex key is accepted (`ORDER BY a.p + 0` under `GROUP BY a.p + 0`),
    // while wrapping it (`(a.p + 0) + 1`) or reading its bare sub-leaf (`a.p`)
    // stays rejected.
    let complex = plus(prop("a", "p"), Expr::Int(0));
    let order = plus(complex.clone(), Expr::Int(1));
    let implicit_items = vec![item(complex.clone()), item(collect(var("c")))];
    check(&implicit_items, &order, None).unwrap();
    check(&items, &complex, Some(std::slice::from_ref(&complex))).unwrap();
    let err = check(&items, &order, Some(std::slice::from_ref(&complex))).unwrap_err();
    assert!(err.to_string().contains("ORDER BY"), "got: {err}");
    let err = check(
        &items,
        &prop("a", "x"),
        Some(&[plus(prop("a", "x"), Expr::Int(1))]),
    )
    .unwrap_err();
    assert!(err.to_string().contains("ORDER BY"), "got: {err}");
}

// ADR-0198 ruling 1: a `*` item carries every in-scope variable as a
// grouping key, so the carried `z` in `collect(n.x) + [z]` resolves.
#[test]
fn star_covers_variable_leaves() {
    let items = vec![
        item(Expr::Star),
        item(plus(collect(prop("n", "x")), Expr::List(vec![var("z")]))),
    ];
    implicit(&items).unwrap();
}

// `*` projects the variables, not their property expressions: the
// unprojected property leaf `n.y` stays rejected (battery i03).
#[test]
fn star_does_not_cover_property_leaves() {
    let items = vec![
        item(Expr::Star),
        item(plus(
            collect(prop("n", "x")),
            Expr::List(vec![prop("n", "y")]),
        )),
    ];
    let err = implicit(&items).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// The projected-item predicate is exact item-expression equality: a
// restated projection matches, any other expression does not, and the
// `*` marker item never stands in for one.
#[test]
fn projected_item_matches_only_the_exact_item_expression() {
    let items = vec![item(prop("n", "x")), item(Expr::Star)];
    assert!(is_projected_item(&items, &prop("n", "x")));
    assert!(!is_projected_item(&items, &prop("n", "y")));
    assert!(!is_projected_item(&[], &prop("n", "x")));
}

// Without `*`, a carried variable that is not projected stays rejected
// (battery i01).
#[test]
fn unprojected_variable_leaf_stays_rejected() {
    let items = vec![item(plus(
        collect(prop("n", "x")),
        Expr::List(vec![var("y")]),
    ))];
    let err = implicit(&items).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// A `*` projection under an explicit GROUP BY key list would silently
// project carried non-key variables with first-row-of-group values
// (wrong-answer audit finding; ADR-0198 Later references): reject it.
#[test]
fn star_with_explicit_group_by_keys_rejected() {
    let items = vec![item(Expr::Star), item(Expr::CountStar)];
    let keys = vec![prop("n", "x")];
    let err = grouped_by(&items, &keys).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// An explicit key list naming exactly the variables `*` expands to is the
// same grouping, so the star stays legal there (GroupByAcceptance [52]
// `RETURN *, count(*) AS cnt GROUP BY a, b`); one variable short leaves a
// carried non-key variable projected with first-row-of-group values.
#[test]
fn star_with_explicit_keys_covering_scope_allowed() {
    let items = vec![item(Expr::Star), item(Expr::CountStar)];
    let scope: crate::binding::Env = ["a", "b"].into_iter().map(scope_binding).collect();
    let keys = vec![var("a"), var("b")];
    grouped_in_scope(&items, &keys, &scope).unwrap();
    let keys = vec![var("a")];
    let err = grouped_in_scope(&items, &keys, &scope).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// `GROUP BY ()` (the empty grouping set) rejects `*` for the same
// reason: the star is not among the (zero) keys.
#[test]
fn star_with_empty_grouping_set_rejected() {
    let items = vec![item(Expr::Star), item(Expr::CountStar)];
    let err = grouped_by(&items, &[]).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// The zero-aggregate form takes the same executor path (an explicit
// GROUP BY with no aggregate items acts as DISTINCT), so the rejection
// must fire before the no-aggregates early return.
#[test]
fn star_with_explicit_group_by_no_aggregate_rejected() {
    let items = vec![item(Expr::Star), item(var("n"))];
    let keys = vec![var("n")];
    let err = grouped_by(&items, &keys).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// `GROUP BY ALL` lowers the `*` item into the key list, where the
// executor expands it to the carried variables: the combination stays
// valid.
#[test]
fn group_by_all_star_allowed() {
    let items = vec![item(Expr::Star), item(Expr::CountStar)];
    let keys = vec![Expr::Star];
    grouped_by(&items, &keys).unwrap();
}

// Implicit grouping (no GROUP BY clause) keeps the ADR-0198 ruling-1
// behavior: `*` carries every in-scope variable as a grouping key.
#[test]
fn implicit_grouping_star_allowed() {
    let items = vec![item(Expr::Star), item(Expr::CountStar)];
    implicit(&items).unwrap();
}

// The zero-aggregate form mixing `*` with explicit items takes the DISTINCT
// path and stays rejected even when the key list covers the scope
// (CollectListConcat s23 `MATCH (n:N) WITH *, n GROUP BY n`).
#[test]
fn star_with_covering_keys_and_no_aggregate_rejected() {
    let items = vec![item(Expr::Star), item(var("n"))];
    let scope: crate::binding::Env = ["n"].into_iter().map(scope_binding).collect();
    let keys = vec![var("n")];
    let err = grouped_in_scope(&items, &keys, &scope).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// Pure zero-aggregate `RETURN * GROUP BY a, b` is allowed when the explicit
// key list covers every variable `*` expands to, and rejected when a carried
// variable is missing from the key list.
#[test]
fn star_with_covering_keys_and_no_aggregate_allowed() {
    let items = vec![item(Expr::Star)];
    let scope: crate::binding::Env = ["a", "b"].into_iter().map(scope_binding).collect();
    grouped_in_scope(&items, &[var("a"), var("b")], &scope).unwrap();
    let err = grouped_in_scope(&items, &[var("a")], &scope).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

// `RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y` (lowered keys `[10, y]`):
// `10 AS x` shadows incoming `x`, so `*` expands only to `y`, which is covered
// by the bare-variable key `y`. An unshadowed variable `z` missing from `keys`
// or a non-grouping shadowing item (`x + 1 AS x` under `GROUP BY y`) stays
// rejected.
#[test]
fn star_with_shadowing_alias_and_explicit_keys() {
    let aliased_x = item_as(Expr::Int(10), "x");
    let cnt = item_as(Expr::CountStar, "cnt");
    let items = vec![item(Expr::Star), aliased_x, cnt.clone()];
    let scope: crate::binding::Env = ["x", "y"].into_iter().map(scope_binding).collect();
    grouped_in_scope(&items, &[Expr::Int(10), var("y")], &scope).unwrap();

    // Uncovered `z` in scope stays rejected.
    let wider_scope: crate::binding::Env = ["x", "y", "z"].into_iter().map(scope_binding).collect();
    let err = grouped_in_scope(&items, &[Expr::Int(10), var("y")], &wider_scope).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );

    // Shadowing item reading an ungrouped variable (`x + 1 AS x` under `GROUP BY y`)
    // is still rejected by the item-grouping loop.
    let bad_alias = item_as(plus(var("x"), Expr::Int(1)), "x");
    let bad_items = vec![item(Expr::Star), bad_alias, cnt];
    let err = grouped_in_scope(&bad_items, &[var("y")], &scope).unwrap_err();
    assert!(
        err.to_string().contains("AmbiguousAggregationExpression"),
        "got: {err}"
    );
}

#[test]
fn a_dynamic_grouping_key_does_not_exempt_its_base_variable() {
    // `GROUP BY a[$k]` groups the keyed property's value, not the base:
    // the bare `a` beside it is its own grouping decision. Under implicit
    // grouping `a` is itself a key (every non-aggregating item is), so
    // the shape that would ask the question — an explicit dynamic key —
    // leaves `a` to the walk, which rejects it as a non-grouping read
    // naming `a`.
    let err = grouped_by(
        &[item(var("a")), item(collect(var("c")))],
        &[dyn_prop(var("a"), param("k"))],
    )
    .expect_err("the bare base is not exempted by the dynamic key");
    assert!(
        err.to_string().contains("`a`") || err.to_string().contains("grouping"),
        "the base read is named: {err}"
    );
}
