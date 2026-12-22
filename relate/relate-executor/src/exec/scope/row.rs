//! Row-level scope operations: user-visible key walks, star-row filtering,
//! nested-body seed stripping, scope-binding carry, and post-write row
//! refresh.

use std::borrow::Cow;
use std::collections::HashSet;

use relate_core::Value;

use crate::csv::carry_position_keys;
use crate::overlay::ExecGraph;
use crate::row::Row;

/// The row's user-visible keys: every key the executor did not synthesize.
pub(crate) fn visible_keys(graph: &ExecGraph<'_>, row: &Row) -> Vec<String> {
    visible_keys_where(graph, row, |_| true)
}

/// The row's user-visible keys minus the star-excluded VALUE bindings —
/// the one visible-key walk over the exclusion, with an empty exclusion
/// set expressing "nothing excluded" as plainly as an absent one.
pub(crate) fn visible_keys_excluding(
    graph: &ExecGraph<'_>,
    row: &Row,
    excluded: &HashSet<String>,
) -> Vec<String> {
    visible_keys_where(graph, row, |k| !excluded.contains(k))
}

/// The one visible-key walk, parameterized by the per-key keep policy:
/// every reader — the plain walk ([`visible_keys`]), the star exclusion
/// ([`visible_keys_excluding`]) and the star DISTINCT pass's kept-column
/// list ([`star_distinct_columns`]) — is this walk plus its own
/// predicate, never a re-spelled keys/internality/collect chain.
fn visible_keys_where(
    graph: &ExecGraph<'_>,
    row: &Row,
    mut keep: impl FnMut(&str) -> bool,
) -> Vec<String> {
    row.keys()
        .filter(|k| !graph.is_internal_key(k) && keep(k))
        .cloned()
        .collect()
}

/// The one star-row keep relation: whether one incoming binding survives
/// a `*` projection — not star-excluded, or named by `kept` (the
/// explicit items' output names; at the row-assembly site, the
/// subclause-named bindings the parked sort keys and trailing filter
/// still read). The star DISTINCT key set, the star output row and the
/// finish tail's star retain are its readers.
pub(crate) fn star_keeps_binding(
    name: &str,
    excluded: &HashSet<String>,
    kept: &HashSet<String>,
) -> bool {
    !excluded.contains(name) || kept.contains(name)
}

/// The star DISTINCT pass's key columns: the row's user-visible kept
/// bindings, then the explicit items' output names not already among
/// them — [`star_keeps_binding`] as the ordered column list the
/// first-seen pass keys on.
pub(crate) fn star_distinct_columns(
    graph: &ExecGraph<'_>,
    row: &Row,
    excluded: &HashSet<String>,
    out_names: &[String],
) -> Vec<String> {
    let kept: HashSet<String> = out_names.iter().cloned().collect();
    let mut columns = visible_keys_where(graph, row, |k| star_keeps_binding(k, excluded, &kept));
    for name in out_names {
        relate_ir::push_unique(&mut columns, name.clone());
    }
    columns
}

/// The seed row of a nested body that sees the enclosing row as its whole
/// scope — the implicit-import forms `CALL { … }`, `CALL (*) { … }` and the
/// expression subqueries `EXISTS { … }` / `COUNT { … }` / `COLLECT { … }`:
/// the enclosing row without the clause engine's internal columns. A
/// `__`-prefixed slot (the match sink's parked `__ord*` sort keys, the
/// `__agg_*` seeds, other clause temporaries) describes the *enclosing*
/// clause and never the body's own state; a body that inherited one reads
/// it as its own and skips items it never evaluated.
///
/// Not for the imperative bodies (`exec_conditional`'s `WHEN`/`ELSE`
/// branches, `foreach_from_stream`'s per-element body): they run on the caller's
/// row unchanged — a sink projection only ever feeds the clause
/// immediately after its MATCH, so a `Conditional`/`Foreach` body can never
/// receive sink-parked `__ord*`/`__agg_*` rows, and no strip is needed.
///
/// The enclosing row's `LOAD CSV` position survives the strip, beside the
/// bindings ([`BodySeed`]).
pub(crate) fn nested_seed_row(graph: &ExecGraph<'_>, row: &Row) -> BodySeed {
    let mut bindings = row.clone();
    bindings.retain(|name, _| !graph.is_internal_key(name));
    BodySeed::new(bindings, row)
}

/// A nested body's seed: the bindings it imports, kept apart from the
/// `LOAD CSV` position columns of the row it was derived from. The
/// position describes the record the enclosing row was read from, not
/// clause state, so `linenumber()`/`file()` answer inside the body
/// whatever it imports (ADR-0731) — but it is no binding: every import
/// set, check set and visible-name walk reads [`Self::bindings`] (as a set,
/// [`Self::key_set`]), a body's importing scope is the bindings alone, and
/// the two meet only in the row the body starts on ([`Self::to_row`]).
#[derive(Clone)]
pub(crate) struct BodySeed {
    bindings: Row,
    /// Only the position columns; empty outside a `LOAD CSV`.
    position: Row,
}

impl BodySeed {
    /// `bindings` with the position columns `source` carries.
    pub(crate) fn new(bindings: Row, source: &Row) -> Self {
        let mut position = Row::new();
        carry_position_keys(source, &mut position);
        Self { bindings, position }
    }

    /// Other `bindings` over this seed's position (a per-arm restriction).
    pub(crate) fn with_bindings(&self, bindings: Row) -> Self {
        Self {
            bindings,
            position: self.position.clone(),
        }
    }

    pub(crate) fn bindings(&self) -> &Row {
        &self.bindings
    }

    /// The binding names as a set — the one owner of a seed's import set.
    pub(crate) fn key_set(&self) -> HashSet<String> {
        self.bindings.keys().cloned().collect()
    }

    pub(crate) fn remove_binding(&mut self, name: &str) {
        self.bindings.shift_remove(name);
    }

    /// The row the body starts on, built once: the bindings plus the
    /// position.
    pub(crate) fn to_row(&self) -> Row {
        let mut row = self.bindings.clone();
        carry_position_keys(&self.position, &mut row);
        row
    }

    /// [`Self::to_row`] for a reader that only borrows it (the existence
    /// probe, a `CALL` body's importing scope row): the bindings
    /// themselves, uncloned, when there is no position.
    pub(crate) fn borrowed_row(&self) -> Cow<'_, Row> {
        if self.position.is_empty() {
            Cow::Borrowed(&self.bindings)
        } else {
            Cow::Owned(self.to_row())
        }
    }

    /// [`Self::to_row`], consuming the seed.
    pub(crate) fn into_row(mut self) -> Row {
        carry_position_keys(&self.position, &mut self.bindings);
        self.bindings
    }
}

/// Insert-if-absent so an existing binding wins — the one precedence
/// spelling: the row side ([`carry_scope_bindings`], over many rows) and
/// the scope side (`ExecScope::adopt_imports`, into the scope's own
/// bindings) are the same policy, never twins re-stated per site.
pub(super) fn carry_into_row(row: &mut Row, scope: &Row) {
    // The empty target takes the scope row whole: one clone (the schema is
    // shared), not a name-by-name rebuild.
    if row.is_empty() {
        row.clone_from(scope);
        return;
    }
    for (name, value) in scope {
        // A present binding wins without cloning its name.
        if !row.contains_key(name) {
            row.insert(name.clone(), value.clone());
        }
    }
}

/// Re-attach the importing-subquery scope bindings a `WITH` projection
/// dropped: a binding already present in the row is the body's own value
/// and wins — [`carry_into_row`] over each row. The keep-visible half of
/// the importing-subquery scope policy (the seed half is
/// [`nested_seed_row`]), shared by the `WITH` arm and the `CALL { … }`
/// NEXT-stage recursion — `ExecScope::adopt_imports` is the scope-side
/// twin of the same precedence.
pub(crate) fn carry_scope_bindings(rows: &mut [Row], scope: &Row) {
    for row in rows {
        carry_into_row(row, scope);
    }
}

/// Fold a write clause's effects back into the rows that drove it: a bound
/// entity the write updated is re-read from the store, and one the write
/// deleted becomes an **empty tombstone** — the same id, no labels, no
/// properties (a returned deleted node renders `()`).
/// The tombstone keeps the identity a later pattern needs: the clause
/// engine still matches a deleted-but-bound variable through it
/// (`node_ok`'s snapshot path), while a fresh scan of the store finds
/// nothing. A deleted entity is never refetched.
pub(crate) fn refresh_rows(graph: &ExecGraph<'_>, rows: &mut [Row]) {
    if !graph.overlay_touches_entities() {
        return;
    }
    for row in rows {
        for (_, slot) in row.iter_mut() {
            match slot {
                Value::Node(n) => {
                    if let Some(fresh) = graph.refreshed_node(n.id) {
                        *slot = Value::from_node(fresh);
                    }
                }
                Value::Relationship(r) => {
                    if let Some(fresh) = graph.refreshed_rel(r.id, r.start, r.end, r.rel_type()) {
                        *slot = Value::from_relationship(fresh);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::*;
    use crate::exec::test_support::{write_scratch, Builder};
    use relate_core::{Node, Relationship};

    #[test]
    fn refresh_rows_leaves_untouched_stub_nodes_as_stubs_when_only_rels_changed() {
        let builder = Builder::new();
        let a = builder.prop_node("a", &["Person"], &[("name", Value::String("Alice".into()))]);
        let b = builder.prop_node("b", &["Person"], &[("name", Value::String("Bob".into()))]);
        let graph = builder.done();
        let scratch = write_scratch(&graph);
        let eg = ExecGraph::write(&graph, &scratch);

        // Create only a relationship in scratch so only rel membership changes
        let _r_id = eg
            .create_rel(a, b, "KNOWS".to_string(), BTreeMap::new())
            .unwrap();
        assert!(!eg.overlay_changes_node_membership());
        assert!(eg.overlay_touches_entities());

        // A stub node (empty properties, like a bound endpoint)
        let stub_a = Node::new(
            a,
            Arc::new(vec!["Person".to_string()]),
            relate_core::PropertyMap::share(BTreeMap::new()),
        );
        let mut row = Row::new();
        row.insert("a".to_string(), Value::from_node(stub_a));
        let mut rows = vec![row];

        refresh_rows(&eg, &mut rows);

        // Untouched stub node 'a' is not materialized into full properties
        let val_a = rows[0].get("a").unwrap();
        if let Value::Node(n) = val_a {
            assert!(
                n.properties().is_empty(),
                "untouched stub node must stay a stub"
            );
        } else {
            panic!("expected Node value");
        }
    }

    #[test]
    fn refresh_rows_refreshes_mutated_nodes_and_tombstones_deleted_entities() {
        let builder = Builder::new();
        let a = builder.prop_node("a", &["Person"], &[("name", Value::String("Alice".into()))]);
        let b = builder.prop_node("b", &["Person"], &[("name", Value::String("Bob".into()))]);
        builder.rel(a, b, "KNOWS", &[("weight", Value::Int(10))]);
        let graph = builder.done();
        let scratch = write_scratch(&graph);
        let eg = ExecGraph::write(&graph, &scratch);

        // Mutate node a, delete node b, delete rel 0
        eg.set_property_node(a, "extra", Value::Int(42));
        eg.delete_rel(0);
        eg.delete_node(b, false);

        let node_a = Node::new(
            a,
            Arc::new(vec!["Person".to_string()]),
            relate_core::PropertyMap::share(BTreeMap::new()),
        );
        let node_b = Node::new(
            b,
            Arc::new(vec!["Person".to_string()]),
            relate_core::PropertyMap::share(BTreeMap::new()),
        );
        let rel = Relationship::new(
            0,
            a,
            b,
            "KNOWS".to_string(),
            relate_core::PropertyMap::share(BTreeMap::new()),
        );

        let mut row = Row::new();
        row.insert("a".to_string(), Value::from_node(node_a));
        row.insert("b".to_string(), Value::from_node(node_b));
        row.insert("r".to_string(), Value::from_relationship(rel));
        let mut rows = vec![row];

        refresh_rows(&eg, &mut rows);

        // 'a' was mutated, so it should be refreshed with new properties
        if let Value::Node(n) = rows[0].get("a").unwrap() {
            assert_eq!(n.properties().get("extra"), Some(&Value::Int(42)));
            assert_eq!(
                n.properties().get("name"),
                Some(&Value::String("Alice".into()))
            );
        } else {
            panic!("expected Node value for 'a'");
        }

        // 'b' was deleted, so it should become an empty tombstone (no labels, no properties)
        if let Value::Node(n) = rows[0].get("b").unwrap() {
            assert!(n.labels().is_empty());
            assert!(n.properties().is_empty());
            assert_eq!(n.id, b);
        } else {
            panic!("expected tombstone Node value for 'b'");
        }

        // 'r' was deleted, so it should become an empty tombstone
        if let Value::Relationship(r) = rows[0].get("r").unwrap() {
            assert!(r.properties().is_empty());
            assert_eq!(r.id, 0);
            assert_eq!(r.rel_type(), "KNOWS");
        } else {
            panic!("expected tombstone Relationship value for 'r'");
        }
    }
}
