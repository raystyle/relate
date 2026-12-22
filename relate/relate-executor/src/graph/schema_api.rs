//! The graph's named-schema surface: named indexes and constraints, and the
//! schema snapshot. Split out of `graph/mod.rs` (LABS-677).

use relate_catalog::{ConstraintDef, IndexDef};

use super::*;

/// Named stamp pairing this graph's local schema generation with the
/// store-level [`DatabasesCatalog`] revision so the two `u64`s cannot be
/// swapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SchemaStamp {
    generation: u64,
    databases_version: u64,
}

/// Per-graph cache of the committed [`SchemaSnapshot`], keyed by
/// [`SchemaStamp`]. Invalidated via [`Self::invalidate`] on catalog/theater
/// mutations and automatically via [`DatabasesCatalog::version`] on
/// store-level database changes.
#[derive(Debug, Default)]
pub(crate) struct SchemaSnapshotCache {
    generation: AtomicU64,
    cell: RwLock<Option<(SchemaStamp, Arc<SchemaSnapshot>)>>,
}

impl SchemaSnapshotCache {
    fn stamp(&self, databases_version: u64) -> SchemaStamp {
        SchemaStamp {
            generation: self.generation.load(Ordering::Acquire),
            databases_version,
        }
    }

    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        *self.cell.write().unwrap() = None;
    }

    fn get_or_build(
        &self,
        databases_version: impl Fn() -> u64,
        build: impl FnOnce() -> SchemaSnapshot,
    ) -> Arc<SchemaSnapshot> {
        let before = self.stamp(databases_version());
        {
            let guard = self.cell.read().unwrap();
            if let Some((stamp, snap)) = &*guard {
                if *stamp == before {
                    return Arc::clone(snap);
                }
            }
        }
        let fresh = Arc::new(build());
        let mut guard = self.cell.write().unwrap();
        if self.stamp(databases_version()) == before {
            *guard = Some((before, Arc::clone(&fresh)));
        }
        fresh
    }
}

impl Graph {
    pub fn named_indexes(&self) -> Vec<IndexDef> {
        self.catalog
            .lock()
            .unwrap()
            .indexes
            .values()
            .cloned()
            .collect()
    }

    /// Capture named indexes, constraints and their SHOW metadata at one
    /// admission boundary. Embedded callers hold the publication read guard
    /// across this call and `pin_now`; direct callers must serialize with
    /// their own graph writers in the same way.
    pub fn schema_snapshot(&self) -> SchemaSnapshot {
        self.schema_snapshot_with_hook(|| {})
    }

    /// Cached shared schema snapshot for read admission, reused across
    /// statements while catalog, theater and databases remain unchanged.
    pub fn schema_snapshot_arc(&self) -> Arc<SchemaSnapshot> {
        self.schema_cache.get_or_build(
            || self.databases().version(),
            || self.schema_snapshot_with_hook(|| {}),
        )
    }

    /// Run a catalog mutation under the catalog lock and invalidate the
    /// schema-snapshot cache once the lock is released if the mutation
    /// succeeded.
    fn mutate_catalog(
        &self,
        f: impl FnOnce(&mut relate_catalog::Catalog) -> Result<()>,
    ) -> Result<()> {
        let res = f(&mut self.catalog.lock().unwrap());
        if res.is_ok() {
            self.invalidate_schema_snapshot();
        }
        res
    }

    pub(super) fn schema_snapshot_with_hook(&self, after_catalog: impl FnOnce()) -> SchemaSnapshot {
        let (indexes, constraints) = {
            let catalog = self.catalog.lock().unwrap();
            (
                catalog.indexes.values().cloned().collect(),
                catalog.constraints.values().cloned().collect(),
            )
        };
        after_catalog();
        // Publication serialization makes these non-overlapping captures
        // (catalog above, then databases + theater in capture_show_schema)
        // atomic to embedded readers, without ever nesting catalog/theater
        // locks.
        let show = self.capture_show_schema();
        SchemaSnapshot {
            indexes,
            constraints,
            show,
        }
    }

    /// The committed SHOW metadata at this instant: the store-level
    /// databases table plus this graph's theater, under the theater lock.
    pub(crate) fn capture_show_schema(&self) -> ShowSchema {
        ShowSchema::capture(self.databases().snapshot(), &self.theater.lock().unwrap())
    }

    pub fn named_constraints(&self) -> Vec<ConstraintDef> {
        self.catalog
            .lock()
            .unwrap()
            .constraints
            .values()
            .cloned()
            .collect()
    }

    /// Install one catalog constraint row. Restore paths only: this mutates
    /// the catalog WITHOUT the maintained constraint-key map (ADR-0439), so
    /// the caller must finish with `rebuild_indexes` / `finish_restore`,
    /// which builds the map from the catalog ∪ the theater's derived set.
    /// Calling it on a live graph would leave a uniqueness constraint the
    /// admission probe cannot see.
    pub fn install_named_constraint(&self, def: ConstraintDef) -> Result<()> {
        self.mutate_catalog(|c| c.insert_constraint(def))
    }

    pub fn named_index(&self, name: &str) -> Option<IndexDef> {
        self.catalog.lock().unwrap().indexes.get(name).cloned()
    }

    /// The committed catalog detail of one named index (the theater's
    /// typed row), `None` when no such index exists — the plan-time
    /// eligibility read (the filter-first vector search's static gate,
    /// ADR-0894), beside [`Self::range_indexed_node_groups`].
    pub fn index_detail(&self, name: &str) -> Option<crate::redo::IndexDetailSpec> {
        self.theater
            .lock()
            .unwrap()
            .index_details
            .get(name)
            .cloned()
    }

    /// By-name constraint probe, the constraint side of [`Self::named_index`].
    pub fn has_constraint(&self, name: &str) -> bool {
        self.catalog.lock().unwrap().constraints.contains_key(name)
    }

    pub fn named_index_by_schema(&self, label: &str, property: &str) -> Option<IndexDef> {
        self.catalog
            .lock()
            .unwrap()
            .index_by_schema(label, property)
            .cloned()
    }

    pub fn install_named_index(&self, def: IndexDef) -> Result<()> {
        self.mutate_catalog(|c| c.insert_index(def))
    }

    /// Apply a `CatalogIndexDetail`: the typed detail and stored options (the
    /// catalog's `CreateIndex` row is a separate op), the postings the detail
    /// covers and, for a fulltext index, its read counter (ADR-0957), then
    /// the schema snapshot's invalidation.
    pub(super) fn install_index_detail(
        &self,
        name: String,
        detail: crate::redo::IndexDetailSpec,
        options: std::collections::BTreeMap<String, relate_core::Value>,
    ) {
        // The typed detail is the only op that knows whether its labels are
        // node labels or relationship types; the catalog's `CreateIndex` row
        // is entity-kind-blind.
        self.record_schema_names(detail.relationship, detail.labels.iter().cloned());
        {
            let mut theater = self.theater.lock().unwrap();
            theater.index_details.insert(name.clone(), detail.clone());
            theater.index_options.insert(name.clone(), options);
        }
        self.refresh_index_charge();
        self.materialize_detail(&detail);
        self.track_fulltext_reads(&name, &detail);
        self.recompute_used();
        self.invalidate_schema_snapshot();
    }

    /// Apply a `DropIndex`: the catalog row, the stored options and detail, the
    /// postings and cached corpora the detail covered, and the read counter —
    /// a re-created index starts again from zero (ADR-0957), whether or not
    /// the dropped row carried a detail — then the schema snapshot's
    /// invalidation.
    pub(super) fn drop_named_index(&self, name: &str) {
        self.catalog.lock().unwrap().drop_index(name);
        let removed = {
            let mut theater = self.theater.lock().unwrap();
            theater.index_options.remove(name);
            theater.index_details.remove(name)
        };
        self.untrack_fulltext_reads(name);
        if let Some(detail) = removed {
            self.drop_detail(&detail);
            self.fulltext_drop_detail(&detail);
            self.refresh_index_charge();
            self.recompute_used();
        }
        self.invalidate_schema_snapshot();
    }

    /// Apply a `DropConstraint`: the catalog row, the derived-constraint and
    /// legacy-unenforced records, and the constraint's key bookkeeping, then
    /// the schema snapshot's invalidation. The name-keyed sibling of
    /// [`Self::drop_named_index`].
    pub(super) fn drop_named_constraint(&self, name: &str) {
        self.catalog.lock().unwrap().drop_constraint(name);
        self.theater
            .lock()
            .unwrap()
            .derived_constraints
            .remove(name);
        self.legacy_unenforced.lock().unwrap().remove(name);
        self.constraint_keys_drop(name);
        self.invalidate_schema_snapshot();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn schema_snapshot_arc_caches_until_mutation() {
        let graph = Graph::default();

        // 1. Two consecutive calls return the exact same Arc instance.
        let snap1 = graph.schema_snapshot_arc();
        let snap2 = graph.schema_snapshot_arc();
        assert!(Arc::ptr_eq(&snap1, &snap2));

        // 2. Index mutation invalidates cache.
        graph
            .install_named_index(IndexDef {
                name: "idx_test".into(),
                label: "Person".into(),
                property: "name".into(),
            })
            .unwrap();
        let snap3 = graph.schema_snapshot_arc();
        assert!(!Arc::ptr_eq(&snap2, &snap3));
        let snap4 = graph.schema_snapshot_arc();
        assert!(Arc::ptr_eq(&snap3, &snap4));

        // 3. Constraint mutation invalidates cache.
        graph
            .install_named_constraint(ConstraintDef {
                name: "c_test".into(),
                relationship: false,
                label: "Person".into(),
                properties: vec!["email".into()],
                kind: "unique".into(),
                property_type: None,
                enforced_label: None,
            })
            .unwrap();
        let snap5 = graph.schema_snapshot_arc();
        assert!(!Arc::ptr_eq(&snap4, &snap5));
        let snap6 = graph.schema_snapshot_arc();
        assert!(Arc::ptr_eq(&snap5, &snap6));

        // 4. databases().put_database invalidates cache via version bump.
        graph.databases().put_database("neo4j", 25, true);
        let snap7 = graph.schema_snapshot_arc();
        assert!(!Arc::ptr_eq(&snap6, &snap7));
        let snap8 = graph.schema_snapshot_arc();
        assert!(Arc::ptr_eq(&snap7, &snap8));
    }
}
