//! The write-time uniqueness check (ADR-0765) as the overlay primitives
//! drive it: each write that gives an entity a constrained tuple is judged
//! against the view right after it lands, the first violation is kept, and
//! the boundary step raises it whatever later writes did.

use std::collections::BTreeMap;

use relate_core::{Error, Value};

use super::unique::select_probe_property;
use super::ExecGraph;
use crate::exec::test_support::write_scratch;
use crate::graph::{EntityId, Graph};

fn unique(view: &ExecGraph<'_>, name: &str, relationship: bool, label: &str, keys: &[&str]) {
    view.create_named_constraint(relate_catalog::ConstraintDef {
        name: name.into(),
        relationship,
        label: label.into(),
        properties: keys.iter().map(|k| k.to_string()).collect(),
        kind: "unique".into(),
        property_type: None,
        enforced_label: None,
    })
    .unwrap();
}

fn props(entries: &[(&str, Value)]) -> BTreeMap<String, Value> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

fn violation(view: &ExecGraph<'_>) -> Option<String> {
    match view.check_unique_writes() {
        Ok(()) => None,
        Err(Error::UniquenessViolation { name, .. }) => Some(name),
        Err(other) => panic!("unexpected error: {other}"),
    }
}

/// A create duplicating a live node is recorded; removing the value or
/// deleting the node afterwards does not clear it, and the boundary step
/// keeps failing.
#[test]
fn a_duplicate_is_kept_whatever_a_later_write_does() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "c_name", false, "City", &["name"]);
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    assert_eq!(violation(&view), None);
    let dup = view
        .create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.set_property_node(dup, "name", Value::Null);
    view.delete_node(dup, true);
    assert_eq!(violation(&view).as_deref(), Some("c_name"));
    assert_eq!(violation(&view).as_deref(), Some("c_name"));
}

/// Removals, a node's own value, other labels and incomplete tuples never
/// violate; a value freed by an earlier write is free.
#[test]
fn writes_without_a_live_duplicate_pass() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "c_name", false, "City", &["name"]);
    unique(&view, "p_ab", false, "P", &["a", "b"]);
    let paris = view
        .create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.set_property_node(paris, "name", text("Paris"));
    view.create_node(vec!["Town".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.set_property_node(paris, "name", text("Lyon"));
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.delete_node(paris, true);
    view.create_node(vec!["City".into()], props(&[("name", text("Lyon"))]))
        .unwrap();
    // Composite: only a complete equal tuple conflicts.
    view.create_node(vec!["P".into()], props(&[("a", Value::Int(1))]))
        .unwrap();
    view.create_node(vec!["P".into()], props(&[("a", Value::Int(1))]))
        .unwrap();
    view.create_node(
        vec!["P".into()],
        props(&[("a", Value::Int(1)), ("b", Value::Int(1))]),
    )
    .unwrap();
    view.create_node(
        vec!["P".into()],
        props(&[("a", Value::Int(1)), ("b", Value::Int(2))]),
    )
    .unwrap();
    assert_eq!(violation(&view), None);
}

/// A label add and a property set are writes too, and a relationship
/// constraint is checked the same way.
#[test]
fn label_adds_property_sets_and_relationships_are_checked() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "c_name", false, "City", &["name"]);
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    let town = view
        .create_node(vec!["Town".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.add_labels(town, &["City".into()]);
    assert_eq!(violation(&view).as_deref(), Some("c_name"));

    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "c_name", false, "City", &["name"]);
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    let rome = view
        .create_node(vec!["City".into()], props(&[("name", text("Rome"))]))
        .unwrap();
    view.set_property_node(rome, "name", text("Paris"));
    view.set_property_node(rome, "name", text("Rome"));
    assert_eq!(violation(&view).as_deref(), Some("c_name"));

    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "r_k", true, "R", &["k"]);
    let a = view.create_node(vec![], BTreeMap::new()).unwrap();
    view.create_rel(a, a, "R".into(), props(&[("k", Value::Int(1))]))
        .unwrap();
    let r = view
        .create_rel(a, a, "R".into(), props(&[("k", Value::Int(2))]))
        .unwrap();
    assert_eq!(violation(&view), None);
    view.set_property_rel(r, "k", Value::Int(1));
    assert_eq!(violation(&view).as_deref(), Some("r_k"));
}

/// A view without uniqueness constraints records nothing, and a constraint
/// created later on the same view is seen by the next write.
#[test]
fn the_constraint_set_is_re_read_after_a_catalog_op() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    assert_eq!(violation(&view), None);
    unique(&view, "c_name", false, "City", &["name"]);
    view.create_node(vec!["City".into()], props(&[("name", text("Lyon"))]))
        .unwrap();
    assert_eq!(violation(&view), None);
    view.create_node(vec!["City".into()], props(&[("name", text("Lyon"))]))
        .unwrap();
    assert_eq!(violation(&view).as_deref(), Some("c_name"));
}

/// A batch restore can bring the catalog-op count back to a value the cache
/// already holds with a different constraint set: the restore drops the
/// cache, so the next write reads the restored catalog.
#[test]
fn a_restore_drops_the_cached_constraint_set() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    let before = view.scratch_snapshot();
    unique(&view, "c_name", false, "City", &["name"]);
    view.create_node(vec!["City".into()], props(&[("name", text("Paris"))]))
        .unwrap();
    view.restore_scratch(before);
    unique(&view, "t_name", false, "Town", &["name"]);
    view.create_node(vec!["City".into()], props(&[("name", text("Oslo"))]))
        .unwrap();
    view.create_node(vec!["City".into()], props(&[("name", text("Oslo"))]))
        .unwrap();
    assert_eq!(violation(&view), None, "the restored-away constraint");
    view.create_node(vec!["Town".into()], props(&[("name", text("Oslo"))]))
        .unwrap();
    view.create_node(vec!["Town".into()], props(&[("name", text("Oslo"))]))
        .unwrap();
    assert_eq!(violation(&view).as_deref(), Some("t_name"));
}

/// ADR-0184: the composite probe selects the constrained property whose
/// committed-plus-scratch bucket is smallest, ties to the lowest index; a
/// single-property constraint selects 0 without consulting the lookup, and
/// a constraint without properties has nothing to probe.
#[test]
fn property_selection_picks_the_smallest_bucket() {
    assert_eq!(select_probe_property(2, |i| [5, 3][i]), Some(1));
    assert_eq!(select_probe_property(2, |i| [3, 5][i]), Some(0));
    assert_eq!(
        select_probe_property(2, |i| [4, 4][i]),
        Some(0),
        "ties go to the lowest index"
    );
    assert_eq!(
        select_probe_property(1, |_| panic!(
            "a single-property constraint consults no lookup"
        )),
        Some(0)
    );
    assert_eq!(
        select_probe_property(0, |_| panic!("no property, no lookup")),
        None
    );
}

/// The catalog epoch a view's cached constraint read is keyed on moves at
/// every change the catalog may have seen, so no two catalogs share one:
/// a catalog op, a redo drain, a batch rebase, a restore and a statement
/// rollback each move it; an entity write does not.
#[test]
fn the_catalog_epoch_moves_with_every_catalog_change() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    let epoch = || scratch.borrow().catalog_epoch;
    let last = std::cell::Cell::new(epoch());
    let moved = |what: &str| {
        let now = epoch();
        assert!(now > last.get(), "{what} moves the epoch");
        last.set(now);
    };
    view.create_node(vec!["City".into()], BTreeMap::new())
        .unwrap();
    assert_eq!(epoch(), last.get(), "an entity write keeps the epoch");
    let checkpoint = view.scratch_snapshot();
    unique(&view, "c_name", false, "City", &["name"]);
    moved("a catalog op");
    view.restore_scratch(checkpoint);
    moved("a restore");
    let mark = scratch.borrow_mut().mark_statement();
    scratch.borrow_mut().rollback_statement(mark).unwrap();
    moved("a statement rollback");
    scratch.borrow_mut().rebase(g.commit_ts());
    moved("a batch rebase");
    scratch.borrow_mut().take_redo();
    moved("a redo drain");
}

/// One entity's grouped property change is judged once, after its last
/// write: a composite tuple may pass through an intermediate duplicate
/// inside the group, while the same two writes outside a group fail at the
/// first. A group still fails on a duplicate it ends on.
#[test]
fn a_grouped_change_is_judged_after_its_last_write() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "l_k", false, "L", &["k1", "k2"]);
    let tuple = |k1: &str, k2: &str| props(&[("k1", text(k1)), ("k2", text(k2))]);
    let node = view
        .create_node(vec!["L".into()], tuple("v1", "v2"))
        .unwrap();
    view.create_node(vec!["L".into()], tuple("v3", "v2"))
        .unwrap();
    view.with_grouped_writes(EntityId::Node(node), || {
        view.set_property_node(node, "k1", text("v3"));
        view.set_property_node(node, "k2", text("v4"));
    });
    assert_eq!(
        violation(&view),
        None,
        "the intermediate (v3, v2) is not judged"
    );
    view.with_grouped_writes(EntityId::Node(node), || {
        view.set_property_node(node, "k2", text("v2"));
        view.set_property_node(node, "k2", text("v2"));
    });
    assert_eq!(
        violation(&view).as_deref(),
        Some("l_k"),
        "the group ends on a duplicate"
    );

    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "l_k", false, "L", &["k1", "k2"]);
    let node = view
        .create_node(vec!["L".into()], tuple("v1", "v2"))
        .unwrap();
    view.create_node(vec!["L".into()], tuple("v3", "v2"))
        .unwrap();
    view.set_property_node(node, "k1", text("v3"));
    view.set_property_node(node, "k2", text("v4"));
    assert_eq!(
        violation(&view).as_deref(),
        Some("l_k"),
        "ungrouped writes are judged one by one"
    );
}

/// The recorded violation carries the constraint's label and property keys
/// beside its name (a relationship constraint names its type as the label),
/// rendered once, with no value in the text.
#[test]
fn the_recorded_violation_names_the_label_and_property_keys() {
    let g = Graph::default();
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    unique(&view, "c_name", false, "City", &["name", "country"]);
    for _ in 0..2 {
        view.create_node(
            vec!["City".into()],
            props(&[("name", text("Paris")), ("country", text("FR"))]),
        )
        .unwrap();
    }
    assert_eq!(
        view.check_unique_writes().unwrap_err().to_string(),
        "semantic error: ConstraintValidationFailed: `c_name` uniqueness \
         (label `City`, properties `name`, `country`)"
    );

    let rels = write_scratch(&g);
    let view = ExecGraph::write(&g, &rels);
    unique(&view, "r_k", true, "R", &["k"]);
    let a = view.create_node(vec![], BTreeMap::new()).unwrap();
    for _ in 0..2 {
        view.create_rel(a, a, "R".into(), props(&[("k", Value::Int(7))]))
            .unwrap();
    }
    assert_eq!(
        view.check_unique_writes().unwrap_err().to_string(),
        "semantic error: ConstraintValidationFailed: `r_k` uniqueness \
         (label `R`, properties `k`)"
    );
}
