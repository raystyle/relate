//! ADR-0901: a conditional's branches and a plain `CALL { … }` body render
//! as body-role plan children — what a plan-walking read-only gate needs to
//! see a write inside them — and stay out of the executed-children walks
//! that PROFILE's totals read.

use crate::common;

use common::fixtures::connection;
use common::plan::{find_executed_node, find_node, metrics, operators, plan};

/// Both `WHEN` branches and the `ELSE` render as children of the
/// `Conditional` operator, in written order, each naming the conditional
/// as its parent; a write in one branch is visible to a tree walk.
#[test]
fn explain_renders_every_branch_of_a_conditional() {
    let mut c = connection();
    let result = c
        .query(
            "EXPLAIN WHEN 1 = 1 THEN CREATE (:CB {i: 1}) RETURN 1 AS x \
             WHEN 1 = 2 THEN RETURN 2 AS x \
             ELSE RETURN 3 AS x",
        )
        .unwrap();
    let root = plan(&result);
    assert_eq!(root.operator, "Conditional");
    assert_eq!(root.details, "2 branch(es), ELSE");
    assert_eq!(
        root.children.len(),
        3,
        "two WHEN branches then the ELSE: {root:?}"
    );
    for child in &root.children {
        assert_eq!(
            child.body_of(),
            Some(root.id),
            "each branch names the conditional as its parent: {child:?}"
        );
        assert!(root.id < child.id, "the operator precedes its branches");
    }
    assert!(
        find_node(&root.children[0], "Create").is_some(),
        "the first branch's CREATE is in its subtree"
    );
    assert!(
        find_node(&root.children[1], "Create").is_none()
            && find_node(&root.children[2], "Create").is_none(),
        "the read-only branches carry no write"
    );
    // The plan-based gate: a write anywhere in the tree is visible.
    assert!(operators(plan(&result)).contains(&"Create"));
    // No `ELSE`: the branches alone.
    let result = c.query("EXPLAIN WHEN 1 = 1 THEN RETURN 1 AS x").unwrap();
    let root = plan(&result);
    assert_eq!(root.children.len(), 1, "one branch, no ELSE: {root:?}");
    assert!(!operators(plan(&result)).contains(&"Create"));
}

/// A plain `CALL { … }` body renders behind the data-flow child, so a
/// `CREATE` inside it is visible to a plan walk (the `CallSubquery`
/// operator is no longer opaque).
#[test]
fn explain_renders_the_plain_call_body() {
    let mut c = connection();
    let result = c
        .query("EXPLAIN UNWIND range(1, 3) AS id CALL (id) { CREATE (:PC {i: id}) }")
        .unwrap();
    let node = find_node(plan(&result), "CallSubquery").expect("the plain call");
    assert_eq!(
        node.children.first().map(|child| child.operator.as_str()),
        Some("Unwind"),
        "the data-flow child stays first: {node:?}"
    );
    let body = node
        .children
        .iter()
        .find(|child| child.operator == "Create")
        .expect("the body's CREATE renders as a plan child");
    assert_eq!(body.body_of(), Some(node.id));
    assert!(operators(plan(&result)).contains(&"Create"));
}

/// PROFILE never counts a body child as an executed operator: the walks
/// that read executed operators and metrics skip every body subtree, and
/// a body node stamps no metrics of its own.
#[test]
fn profile_does_not_count_body_children_as_executed() {
    let mut c = connection();
    let result = c
        .query("PROFILE WHEN 1 = 1 THEN CREATE (:PB {i: 1}) RETURN 1 AS x ELSE RETURN 2 AS x")
        .unwrap();
    let root = plan(&result);
    assert_eq!(root.executed_children().count(), 0, "{root:?}");
    assert!(find_executed_node(root, "Create").is_none());
    for child in &root.children {
        assert!(
            metrics(child).is_none(),
            "a body node has no metrics: {child:?}"
        );
    }
    let result = c
        .query("PROFILE UNWIND range(1, 3) AS id CALL (id) { CREATE (:PP {i: id}) }")
        .unwrap();
    assert!(find_executed_node(plan(&result), "Create").is_none());
}
