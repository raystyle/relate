//! ADR-0462 (LABS-606) depth-cap tests: the iterative checker, the
//! construction boundary, and the four renderers' agreement — split from
//! `value/tests.rs` for the file-size rule (the `exec/integer_arg_tests.rs`
//! convention).
//!
//! Over-cap fixtures (values deeper than [`MAX_VALUE_DEPTH`]) are leaked with
//! `std::mem::forget`: their derived recursive `Drop` is only depth-safe
//! behind the construction cap, and these fixtures are deliberately past it.

use super::depth::{claim_holds_within as claim_holds, DepthWalk};
use super::*;
use std::sync::Arc;

/// `n` nested lists containing a null leaf: a value of container depth `n`.
fn nested(n: u32) -> Value {
    let mut v = Value::List(Vec::new().into());
    for _ in 1..n {
        v = Value::List(vec![v].into());
    }
    v
}

/// ADR-0462: `depth_within` counts container levels — a scalar is 0, `[]`
/// is 1, `[[]]` is 2 — and the boundary is exactly [`MAX_VALUE_DEPTH`].
#[test]
fn depth_within_counts_container_levels() {
    assert!(Value::Int(1).depth_within(0));
    assert!(nested(1).depth_within(1));
    assert!(!nested(2).depth_within(1));
    assert!(nested(MAX_VALUE_DEPTH).depth_within(MAX_VALUE_DEPTH));
    assert!(!nested(MAX_VALUE_DEPTH + 1).depth_within(MAX_VALUE_DEPTH));
    // The map arm nests too.
    let mut m = BTreeMap::new();
    m.insert("a".to_string(), nested(MAX_VALUE_DEPTH));
    let map = Value::map(m);
    assert!(!map.depth_within(MAX_VALUE_DEPTH));
    assert!(map.depth_within(MAX_VALUE_DEPTH + 1));
}

/// The checker is iterative: a value far deeper than any stack could hold
/// is walked (and rejected) without recursing.
#[test]
fn depth_within_is_iterative_on_a_deep_narrow_value() {
    let v = nested(5000);
    assert!(v.depth_within(5000));
    assert!(!v.depth_within(4999));
    // A byte budget would not early-exit here — the value is tiny — so the
    // depth half of the walk is what stops it.
    assert_eq!(logical_bytes_within([&v], u64::MAX), None);
    // Leak: see the module's over-cap fixture policy.
    std::mem::forget(v);
}

/// The checked constructors accept an at-cap container and throw the typed
/// `ValueDepthExceeded` execution error one level deeper.
#[test]
fn checked_constructors_enforce_the_depth_cap() {
    let mut at_cap = Value::List(Vec::new().into());
    for _ in 1..MAX_VALUE_DEPTH {
        at_cap = Value::checked_list(vec![at_cap]).expect("at-cap construction");
    }
    assert!(at_cap.depth_within(MAX_VALUE_DEPTH));

    let err = Value::checked_list(vec![at_cap.clone()]).expect_err("501 levels must reject");
    assert!(
        err.to_string().starts_with("ValueDepthExceeded:"),
        "typed payload: {err}"
    );
    let mut m = BTreeMap::new();
    m.insert("a".to_string(), at_cap.clone());
    let err = Value::checked_map(m).expect_err("501 levels must reject");
    assert!(err.to_string().starts_with("ValueDepthExceeded:"));
    drop(at_cap);
}

/// ADR-0462 boundary: a path's embedded node/relationship entities are not
/// an extra container level. All four walkers — `depth_within`,
/// `to_cypher_literal`, `to_json_plain` and `value_to_cypher` — must agree
/// that a path whose node property holds `MAX_VALUE_DEPTH - 1` nested lists
/// sits exactly at the cap and renders fully; one more level trips the
/// guard.
#[test]
fn path_walkers_agree_on_the_depth_boundary() {
    fn path_with_property_list(n: u32) -> Value {
        let prop = nested(n);
        let mut props = BTreeMap::new();
        props.insert("p".to_string(), prop);
        let node = Node::new(
            1,
            Arc::new(vec!["N".to_string()]),
            PropertyMap::share(props),
        );
        Value::from_path(Path {
            nodes: vec![node],
            rels: Vec::new(),
        })
    }
    fn json_array_depth(v: &serde_json::Value) -> usize {
        match v {
            serde_json::Value::Array(xs) => 1 + xs.iter().map(json_array_depth).max().unwrap_or(0),
            _ => 0,
        }
    }
    fn cypher_list_depth(v: &relate_model::CypherValue) -> usize {
        match v {
            relate_model::CypherValue::List(xs) => {
                1 + xs.iter().map(cypher_list_depth).max().unwrap_or(0)
            }
            _ => 0,
        }
    }

    let property_levels = MAX_VALUE_DEPTH - 1;
    let at_cap = path_with_property_list(property_levels);
    // Path level 1 + `property_levels` list levels = exactly the cap.
    assert!(at_cap.depth_within(MAX_VALUE_DEPTH));
    assert!(!at_cap.depth_within(MAX_VALUE_DEPTH - 1));

    let literal = at_cap.to_cypher_literal();
    assert!(
        !literal.contains(DEPTH_LIMIT_MARKER),
        "at-cap path must render fully, got: {literal}"
    );

    let json = at_cap.to_json_plain();
    assert_eq!(
        json_array_depth(&json["nodes"][0]["properties"]["p"]),
        property_levels as usize
    );

    let cypher = crate::convert::value_to_cypher(&at_cap);
    let relate_model::CypherValue::Path { nodes, .. } = &cypher else {
        panic!("value_to_cypher must keep the path shape");
    };
    let relate_model::CypherValue::Node { properties, .. } = &nodes[0] else {
        panic!("value_to_cypher must keep the node shape");
    };
    assert_eq!(
        cypher_list_depth(&properties["p"]),
        property_levels as usize
    );

    // One level past the cap trips every guard: `depth_within` says no and
    // the literal walker saturates instead of recursing.
    let over = path_with_property_list(MAX_VALUE_DEPTH);
    assert!(!over.depth_within(MAX_VALUE_DEPTH));
    assert!(over.to_cypher_literal().contains(DEPTH_LIMIT_MARKER));

    // Leak: see the module's over-cap fixture policy.
    std::mem::forget(over);
}

/// ADR-0462: `cypher_eq` threads the same depth guard as its sibling
/// comparison walkers. At the cap it compares fully; one level past, the
/// container arms saturate to `false` instead of recursing (unreachable
/// behind the checked constructors).
#[test]
fn cypher_eq_saturates_past_the_value_depth_cap() {
    let at_cap = nested(MAX_VALUE_DEPTH);
    assert_eq!(at_cap.cypher_eq(&at_cap), Value::Bool(true));
    let over = nested(MAX_VALUE_DEPTH + 1);
    assert_eq!(over.cypher_eq(&over), Value::Bool(false));
    // Leak: see the module's over-cap fixture policy.
    std::mem::forget(over);
}

/// ADR-0462 security regression (PR #547 round-5): the depth walk memoizes
/// container payloads by identity, so a fan-out DAG costs work linear in the
/// number of distinct payloads — not the exponential expanded node count.
/// Forty doublings would be 2^40 expanded visits on the old walk; the
/// memoized walk answers instantly. A legitimately shared subtree still
/// contributes its own max depth, not a doubled count.
#[test]
fn shared_fan_out_depth_is_linear_in_distinct_payloads() {
    let mut value = nested(1);
    for _ in 0..40 {
        value = Value::List(vec![value.clone(), value].into());
    }
    assert_eq!(value.depth(), 41);
    assert!(!value.depth_within(40));
    assert!(value.depth_within(41));

    let leaf = nested(3);
    let shared = Value::List(vec![leaf.clone(), leaf.clone()].into());
    assert_eq!(shared.depth(), 4);
}

/// REL8-2745: inside a `SharedDepthScope` a large list met below the walk's
/// root is measured once and remembered (the answer unchanged), the scope
/// holds clones only while it lives, and a walk's root is never retained.
#[test]
fn a_shared_depth_scope_remembers_large_inner_lists_and_releases_them() {
    let big = Arc::new(vec![Value::Int(1); 1000]);
    {
        let _scope = SharedDepthScope::enter();
        let outer = Value::List(vec![Value::List(Arc::clone(&big)), Value::Int(0)].into());
        assert_eq!(outer.depth(), 2);
        assert_eq!(Arc::strong_count(&big), 3, "the scope holds one clone");
        // Second walk over a fresh outer list: the remembered depth is used.
        let again = Value::List(vec![Value::List(Arc::clone(&big)), Value::Int(1)].into());
        assert_eq!(again.depth(), 2);
        assert_eq!(Arc::strong_count(&big), 4, "no second clone is taken");
        // A big list as the walk's own root is not retained.
        let root = Value::List(Arc::new(vec![Value::Int(1); 1000]));
        let Value::List(root_arc) = &root else {
            unreachable!()
        };
        assert_eq!(root.depth(), 1);
        assert_eq!(Arc::strong_count(root_arc), 1);
    }
    assert_eq!(Arc::strong_count(&big), 1, "the scope released its clones");
}

/// A remembered depth never hides a cap breach: a large list that is itself
/// deep keeps its true depth when carried under a fresh outer list.
#[test]
fn a_remembered_depth_still_enforces_the_cap() {
    let _scope = SharedDepthScope::enter();
    let mut inner = vec![Value::Int(1); 300];
    inner.push(nested(MAX_VALUE_DEPTH - 1));
    let inner = Value::List(inner.into());
    for _ in 0..2 {
        let carried = Value::List(vec![inner.clone(), Value::Int(0)].into());
        assert!(Value::checked_list(vec![carried]).is_err());
    }
}

/// A container of scalars answers its depth without the walk (a flat list,
/// a flat map, an entity with scalar properties is depth 1; a scalar is 0),
/// and the answer is the walk's: wrapping the same value once more reaches
/// the walk — the wrapper's child is a container — and must read one level
/// deeper, whichever shape sits inside.
#[test]
fn a_flat_container_is_depth_one_and_agrees_with_the_walk() {
    let mut props = BTreeMap::new();
    props.insert("p".to_string(), Value::Int(1));
    props.insert("q".to_string(), Value::String("s".into()));
    let node = Node::new(
        1,
        Arc::new(vec!["N".to_string()]),
        PropertyMap::share(props.clone()),
    );
    let flat: Vec<(&str, Value)> = vec![
        ("empty list", Value::List(Vec::new().into())),
        (
            "scalar list",
            Value::List(vec![Value::Null, Value::Int(1), Value::Bool(true)].into()),
        ),
        ("flat map", Value::map(props)),
        ("empty map", Value::map(BTreeMap::new())),
        ("node", Value::from_node(node.clone())),
        (
            "path of one node",
            Value::from_path(Path {
                nodes: vec![node],
                rels: Vec::new(),
            }),
        ),
    ];
    assert_eq!(Value::Int(7).depth(), 0);
    for (what, value) in flat {
        // A path's children are its entities' property values, so every
        // shape here holds scalars only.
        assert_eq!(value.depth(), 1, "{what}");
        let wrapped = Value::List(vec![value].into());
        assert_eq!(wrapped.depth(), 2, "{what}, wrapped");
    }
    // One nested child anywhere in the list takes the walk: [1, [2], 3].
    let mixed = Value::List(
        vec![
            Value::Int(1),
            Value::List(vec![Value::Int(2)].into()),
            Value::Int(3),
        ]
        .into(),
    );
    assert_eq!(mixed.depth(), 2);
    // The checked constructors read the same answer.
    assert!(Value::checked_list(vec![Value::Int(1)]).is_ok());
    assert!(Value::checked_map(BTreeMap::from([("a".to_string(), Value::Int(1))])).is_ok());
}

/// REL8-3975: the debug claim check skips an element whose depth walk
/// saturates its step budget, and still fails a completed walk deeper than
/// the claim. A tiny budget stands in for the production 10M-step one.
#[test]
fn claim_holds_skips_a_saturated_walk_and_fails_a_completed_deeper_one() {
    // Walk steps: one Enter and one Exit per container, one per scalar.
    let acc = Value::List(
        (0..5)
            .map(Value::Int)
            .chain([Value::List(Vec::new().into())])
            .collect::<Vec<_>>()
            .into(),
    );
    let budget = 9;
    assert!(
        matches!(acc.walk_with_budget(budget), DepthWalk::Complete(2)),
        "acc fits"
    );
    let wrapped = Value::List(vec![acc.clone()].into());
    assert!(
        matches!(wrapped.walk_with_budget(budget), DepthWalk::Saturated),
        "[acc] saturates"
    );

    // The reduce `[acc]` claim: child depth = acc's depth. Unmeasured: holds.
    assert!(claim_holds(std::slice::from_ref(&acc), 2, budget));
    assert!(claim_holds(std::slice::from_ref(&wrapped), 2, budget));
    // A completed walk deeper than the claim still fails.
    assert!(!claim_holds(std::slice::from_ref(&acc), 1, budget));
    assert!(!claim_holds(&[nested(3)], 2, budget));
}
