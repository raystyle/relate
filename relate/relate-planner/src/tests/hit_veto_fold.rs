//! The plan-cache hit veto's base-resolution fold — the planner pins:
//! the element-preserving reads ADR-0789's list-subscript class sees
//! through (a comprehension's elements, `tail()`'s return, a
//! map-literal constant-key read in both spellings, inline and
//! alias-carried), the declines the reference keeps, and the shapes
//! that never veto (a scalar entry's type-tagged template key,
//! an output-only `keys()` statement, a whole terminal RETURN item).
//! Driven over placeholder-parameterized plans — the facade's
//! admission call under the auto-literal guard; the cache twins live
//! in the engine's integration suite.

use std::collections::BTreeMap;

use relate_core::Value;

use super::*;

fn string(value: &str) -> Value {
    Value::String(value.into())
}

fn list(values: &[Value]) -> Value {
    Value::List(values.to_vec().into())
}

/// Whether the veto fires for `template` under the placeholder
/// `values` — the facade's admission call (the guard installs the
/// values, so the placeholders resolve inside).
fn vetoed(template: &str, values: &[(&str, Value)]) -> bool {
    let params: BTreeMap<String, Value> = values
        .iter()
        .map(|(name, value)| ((*name).to_string(), value.clone()))
        .collect();
    plan_has_bound_value_dependent_site(&plan_of(template), &params)
}

/// One subscript over each new base, the index and the element both
/// pinned by the values: the comprehension (both lowered spellings of
/// its projection, and a `WHERE` form — the predicate is never typed),
/// `tail()`, and the map-literal key read (the `['k']` subscript and
/// `.k` property spellings, inline and alias-carried) each resolve to
/// the underlying pinned list's element, so the existing
/// list-subscript class fires (live 2026.10.2).
#[test]
fn comprehension_tail_and_map_key_bases_resolve_the_pinned_element() {
    let ints = [
        ("__AUTO_LIST_0__", list(&[Value::Int(1)])),
        ("__AUTO_STR_1__", string("k")),
        ("__AUTO_INT_2__", Value::Int(0)),
    ];
    for template in [
        "RETURN [x IN $__AUTO_LIST_0__ | x][$__AUTO_INT_2__] * 2 AS r",
        "RETURN [x IN $__AUTO_LIST_0__][$__AUTO_INT_2__] * 2 AS r",
        "RETURN [x IN $__AUTO_LIST_0__ WHERE true][$__AUTO_INT_2__] * 2 AS r",
        "RETURN [x IN $__AUTO_LIST_0__ | x * 2][$__AUTO_INT_2__] * 2 AS r",
        "RETURN tail($__AUTO_LIST_0__)[$__AUTO_INT_2__] * 2 AS r",
        "RETURN {k: $__AUTO_LIST_0__}[$__AUTO_STR_1__][$__AUTO_INT_2__] * 2 AS r",
        "RETURN {k: $__AUTO_LIST_0__}.k[$__AUTO_INT_2__] * 2 AS r",
        "WITH {k: $__AUTO_LIST_0__} AS m RETURN m[$__AUTO_STR_1__][$__AUTO_INT_2__] * 2 AS r",
        "WITH [x IN $__AUTO_LIST_0__ | x] AS l RETURN l[$__AUTO_INT_2__] * 2 AS r",
        "WITH tail($__AUTO_LIST_0__) AS t RETURN t[$__AUTO_INT_2__] * 2 AS r",
        // An entry the inline cannot collapse — the aggregation keeps
        // the WITH binding — resolves through the pin's carried
        // entries, the front's `MapEntries` scope payload mirrored.
        "UNWIND $__AUTO_LIST_0__ AS x WITH {k: collect(x)} AS m \
         RETURN m[$__AUTO_STR_1__][$__AUTO_INT_2__] * 2 AS r",
        // A key the statement spells as a variable still vetoes once
        // inlined: the planner's projection inline collapses the
        // parameter-valued key into the constant-key read (the cached
        // plan never carries the variable), and the veto cannot
        // distinguish it from the `['k']` spelling — one wasted
        // compile per hit, the safe direction; the cold compile the
        // veto falls to keeps the front's own per-row answer.
        "WITH {k: $__AUTO_LIST_0__} AS m, $__AUTO_STR_1__ AS key \
         RETURN m[key][$__AUTO_INT_2__] * 2 AS r",
        // Nested map-literal reads (both spellings): the whole map is
        // one placeholder whatever its entries, so a read chaining
        // through a map-valued entry reaches inner values the template
        // text does not capture — the one-level list entry's veto, one
        // level deeper (rust-review's shapes, live 2026.10.2: the cold
        // compile types and rejects the mismatched twin).
        "RETURN {k: {j: $__AUTO_LIST_0__}}[$__AUTO_STR_1__][$__AUTO_STR_2__][$__AUTO_INT_3__] * 2 AS r",
        "RETURN {k: {j: $__AUTO_LIST_0__}}.k['j'][$__AUTO_INT_3__] * 2 AS r",
    ] {
        assert!(vetoed(template, &ints), "`{template}` must veto");
    }
}

/// The declines the reference keeps (live 2026.10.2): a heterogeneous
/// domain, an empty list, a caller's own list parameter (no element
/// kind in its static type) and an absent key all leave the read
/// per-row — no class fires, the hits serve.
#[test]
fn undecided_bases_keep_their_hits() {
    let heterogeneous = [
        ("__AUTO_LIST_0__", list(&[Value::Int(1), string("a")])),
        ("__AUTO_STR_1__", string("k")),
        ("__AUTO_INT_2__", Value::Int(0)),
    ];
    for template in [
        "RETURN [x IN $__AUTO_LIST_0__ | x][$__AUTO_INT_2__] * 2 AS r",
        "RETURN tail($__AUTO_LIST_0__)[$__AUTO_INT_2__] * 2 AS r",
        "RETURN {k: $__AUTO_LIST_0__}[$__AUTO_STR_1__][$__AUTO_INT_2__] * 2 AS r",
        "WITH {k: $__AUTO_LIST_0__} AS m RETURN m[$__AUTO_STR_1__][$__AUTO_INT_2__] * 2 AS r",
    ] {
        assert!(!vetoed(template, &heterogeneous), "`{template}` declines");
    }
    let empty = [
        ("__AUTO_LIST_0__", list(&[])),
        ("__AUTO_INT_2__", Value::Int(0)),
    ];
    assert!(!vetoed(
        "RETURN tail($__AUTO_LIST_0__)[$__AUTO_INT_2__] * 2 AS r",
        &empty
    ));
    for template in [
        "RETURN [x IN $l | x][0] * 2 AS r",
        "RETURN tail($l)[0] * 2 AS r",
    ] {
        assert!(
            !vetoed(template, &[("l", list(&[Value::Int(1)]))]),
            "`{template}` declines"
        );
    }
    let absent = [
        ("__AUTO_LIST_0__", list(&[Value::Int(1)])),
        ("__AUTO_STR_1__", string("absent")),
        ("__AUTO_INT_2__", Value::Int(0)),
    ];
    assert!(!vetoed(
        "RETURN {k: $__AUTO_LIST_0__}[$__AUTO_STR_1__][$__AUTO_INT_2__] * 2 AS r",
        &absent
    ));
    // A property read anywhere in a list literal leaves the list
    // element-less — wherever it sits: the undecided item defers the
    // decoration, it never truncates the walk to the earlier items'
    // intersection (rust-review's `[1, n.x]` shape, live 2026.10.2:
    // per-row, so the hit serves).
    assert!(!vetoed(
        "MATCH (n) WITH [1, n.x] AS l RETURN l[$__AUTO_INT_2__] * 2 AS r",
        &[("__AUTO_INT_2__", Value::Int(0))]
    ));
}

/// A scalar-valued map entry never vetoes: the placeholder's type tag
/// rides the template key (`$__AUTO_INT_0__`), so no verdict can flip
/// across hits. An output-only `keys()` statement never vetoes — the
/// `List<String>` return is the name's, not the values' (typed even
/// for an unknown map argument); a `keys()` read subscripted into a
/// further expression joins the declared-return rows' veto class, the
/// same behavior `labels()`/`nodes()` subscripts show (the engine's
/// integration suite pins those cache twins). And a whole terminal
/// RETURN item over each new base is only output — the terminal
/// exception holds, its hits serve.
#[test]
fn scalar_entries_keys_and_terminal_items_never_veto() {
    assert!(!vetoed(
        "WITH {k: $__AUTO_INT_0__} AS m RETURN m[$__AUTO_STR_1__] * 2 AS r",
        &[
            ("__AUTO_INT_0__", Value::Int(1)),
            ("__AUTO_STR_1__", string("k"))
        ]
    ));
    assert!(!vetoed(
        "RETURN keys({k: $__AUTO_LIST_0__}) AS r",
        &[("__AUTO_LIST_0__", list(&[Value::Int(1)]))]
    ));
    let values = [
        ("__AUTO_LIST_0__", list(&[Value::Int(1)])),
        ("__AUTO_STR_1__", string("k")),
        ("__AUTO_INT_2__", Value::Int(0)),
    ];
    for template in [
        "RETURN [x IN $__AUTO_LIST_0__ | x][$__AUTO_INT_2__] AS r",
        "RETURN tail($__AUTO_LIST_0__)[$__AUTO_INT_2__] AS r",
        "RETURN {k: $__AUTO_LIST_0__}[$__AUTO_STR_1__][$__AUTO_INT_2__] AS r",
    ] {
        assert!(!vetoed(template, &values), "`{template}` is only output");
    }
}

/// The review's pathological shape (REL8-2920's security round 2): a
/// name accumulating one decorated-list pin per WITH — six distinct
/// element kinds — iterated by eight nested comprehensions. The
/// comprehension fold layers every domain element kind at once and
/// folds each projection exactly once, so the pass stays bounded
/// however the two counts multiply; the per-domain-candidate re-fold
/// this hoist replaced made this one shape cost candidates^depth
/// folds on every plan-cache hit. The output-only spelling keeps its
/// no-veto verdict (nothing but output); the WITH-subscript spelling
/// vets — both within bounded work.
#[test]
fn nested_comprehensions_over_a_multi_pinned_alias_stay_bounded() {
    let values = [
        ("__AUTO_LIST_0__", list(&[Value::Int(1)])),
        ("__AUTO_LIST_1__", list(&[Value::Float(1.5)])),
        ("__AUTO_LIST_2__", list(&[string("a")])),
        ("__AUTO_LIST_3__", list(&[Value::Bool(true)])),
        ("__AUTO_LIST_4__", list(&[Value::Null])),
        ("__AUTO_LIST_5__", list(&[list(&[Value::Int(1)])])),
    ];
    let pins = "WITH $__AUTO_LIST_0__ AS v WITH $__AUTO_LIST_1__ AS v \
                WITH $__AUTO_LIST_2__ AS v WITH $__AUTO_LIST_3__ AS v \
                WITH $__AUTO_LIST_4__ AS v WITH $__AUTO_LIST_5__ AS v";
    let nested = "[a IN v | [b IN v | [c IN v | [d IN v | [e IN v | [f IN v | [g IN v | \
                  [h IN v | h]]]]]]]]";
    assert!(
        !vetoed(&format!("{pins} RETURN {nested} AS r"), &values),
        "the output-only statement answers — no class fires, the fold bounded"
    );
    assert!(
        vetoed(
            &format!("{pins} WITH {nested} AS w WITH w[0] AS z RETURN z"),
            &values
        ),
        "the WITH-subscript statement vets — w's element kinds are the values'"
    );
}

/// The budget's safe direction, pinned from both sides of the cap: an
/// output-only statement at the cap keeps its verdict (no class
/// fires), and one comprehension past it vets — the exhausted site is
/// treated as value-dependent and the hit falls to an uncached
/// compile, never the under-veto direction.
#[test]
fn an_exhausted_comprehension_budget_takes_the_veto_direction() {
    fn output_only_items(comps: usize) -> String {
        let items = (0..comps)
            .map(|index| format!("[x{index} IN $__AUTO_LIST_0__ | x{index}] AS r{index}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("RETURN {items}")
    }
    let values = [("__AUTO_LIST_0__", list(&[Value::Int(1)]))];
    let cap = crate::hit_veto::COMP_FOLD_LIMIT as usize;
    assert!(
        !vetoed(&output_only_items(cap), &values),
        "at the cap the pass still answers"
    );
    assert!(
        vetoed(&output_only_items(cap + 1), &values),
        "one comprehension past the cap vets — the safe direction"
    );
}
