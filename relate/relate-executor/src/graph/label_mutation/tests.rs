//! The label-mutation twins' contract tests: the no-op model's one early
//! exit and the effect-recording WAL row (LABS-425).

use super::*;

/// LABS-425 (PR #486's round): remove_labels guards on the effect, not
/// the request's resolution — every no-op shape (an empty request, a
/// name interned elsewhere but not carried by the node, a name never
/// interned, a missing node) takes the one early exit and leaves no
/// trace: no version push (the node's chain does not grow), no WAL row.
/// A real removal still pushes both — the guard must not eat the effect.
#[test]
fn remove_labels_no_op_shapes_push_no_version_and_no_wal_row() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let a = g.create_node(vec!["A".into()], BTreeMap::new()).unwrap();
    // "Foo" is interned — on another node — but not carried by `a`.
    g.create_node(vec!["Foo".into()], BTreeMap::new()).unwrap();
    g.commit_write();
    let chain = g.node_chain_len(a);

    g.begin_write().unwrap();
    // Interned elsewhere, not carried: the request resolves, the effect
    // does not — no version push, no WAL row.
    g.remove_labels(a, &["Foo".into()]);
    assert_eq!(g.node_chain_len(a), chain);
    // The empty request: the same single early exit.
    g.remove_labels(a, &[]);
    assert_eq!(g.node_chain_len(a), chain);
    // A name never interned at all: ditto.
    g.remove_labels(a, &["Ghost".into()]);
    assert_eq!(g.node_chain_len(a), chain);
    assert!(g.pending_redo_snapshot().is_empty());

    // The effect still lands: a carried label pushes its version and its
    // effect-recording WAL row.
    g.remove_labels(a, &["A".into()]);
    assert_eq!(g.node_chain_len(a), chain + 1);
    assert_eq!(
        g.pending_redo_snapshot(),
        vec![RedoOp::remove_labels(a, vec!["A".to_string()])]
    );
    g.commit_write();
    assert_eq!(g.pattern_label_count_exact("A"), 0);

    // A missing node: the same no trace, no panic.
    g.begin_write().unwrap();
    g.remove_labels(9999, &["Foo".into()]);
    assert!(g.pending_redo_snapshot().is_empty());
    g.commit_write();
}

/// ADR-0900 decisions 7-9: a node's labels are an interned set, so the
/// request order and duplicate spellings name the same set, the ids are
/// stored sorted, and a `remove` then `add` of one label lands back on the
/// set another node already carries.
#[test]
fn label_sets_are_hash_consed_and_transitions_round_trip() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let ab = g
        .create_node(vec!["A".into(), "B".into()], BTreeMap::new())
        .unwrap();
    let ba = g
        .create_node(vec!["B".into(), "A".into()], BTreeMap::new())
        .unwrap();
    let dup = g
        .create_node(vec!["B".into(), "A".into(), "B".into()], BTreeMap::new())
        .unwrap();
    g.commit_write();

    let set_of = |id| {
        let vers = g.nodes.get(&id).unwrap();
        vers.live().map(|v| v.live.labels).unwrap()
    };
    assert_eq!(set_of(ab), set_of(ba), "the request order names no set");
    assert_eq!(set_of(ab), set_of(dup), "a duplicate label names no set");
    let ids = g.interner.label_set_ids(set_of(ab));
    assert_eq!(ids.len(), 2);
    assert!(
        ids.windows(2).all(|w| w[0] < w[1]),
        "ids are stored sorted and unique"
    );

    let before = set_of(ab);
    g.begin_write().unwrap();
    g.remove_labels(ab, &["A".into()]);
    let without = set_of(ab);
    assert_ne!(without, before);
    assert_eq!(g.interner.label_set_ids(without).len(), 1);
    g.add_labels(ab, &["A".into()]);
    assert_eq!(set_of(ab), before, "add(remove(s, A), A) == s");
    g.commit_write();
}
