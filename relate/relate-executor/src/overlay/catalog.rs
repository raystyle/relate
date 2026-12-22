//! Catalog views of the overlay: the committed (or admitted) catalog with
//! the scratch's catalog ops replayed over it (ADR-0172 §8), and the named
//! index / constraint DDL that appends those ops.

use std::collections::{BTreeMap, BTreeSet};

use relate_catalog::{ConstraintDef, IndexDef};
use relate_core::Result;

use crate::graph::index_reads::IndexReadStats;
use crate::graph::{QueryStats, ShowSchema};
use crate::redo::{CatalogName, IndexFacts, IndexKindSpec, RedoOp};

use super::{ExecGraph, WriteScratch};

/// A catalog definition keyed by its name, for the overlay fold
/// [`ExecGraph::named_defs`] shares.
trait NamedDef {
    fn def_name(&self) -> &str;
}

impl NamedDef for IndexDef {
    fn def_name(&self) -> &str {
        &self.name
    }
}

impl NamedDef for ConstraintDef {
    fn def_name(&self) -> &str {
        &self.name
    }
}

/// The catalog facts of a view (ADR-0363 decision 5): the committed catalog
/// or interner plus the names the view's write overlay named. The overlay's
/// redo log is its write record — no second name set — read through
/// [`RedoOp::catalog_names`], so a label, type or key a transaction just
/// wrote is known before the commit publishes it.
impl ExecGraph<'_> {
    /// Whether this view's catalog knows `label`: the committed catalog or a
    /// label any scratch write named. The committed contract is monotone (a
    /// label outlives its last node); the scratch side keeps it: a create or
    /// label change counts even if a later write removed it.
    pub fn has_label(&self, label: &str) -> bool {
        self.base.has_label(label) || self.scratch_wrote(|scratch| scratch.has_written_label(label))
    }

    /// Whether this view's catalog knows relationship type `rel_type`; the
    /// label contract applies unchanged.
    pub fn has_rel_type(&self, rel_type: &str) -> bool {
        self.base.has_rel_type(rel_type)
            || self.scratch_wrote(|scratch| scratch.has_written_rel_type(rel_type))
    }

    /// Whether this view's interner knows property key `key`: the committed
    /// interner or a property key any scratch write named. A hit still only
    /// suppresses a warning; a miss is a true miss.
    pub fn has_property_key(&self, key: &str) -> bool {
        self.base.has_property_key(key)
            || self.scratch_wrote(|scratch| scratch.has_written_property_key(key))
    }

    /// Run a catalog question against the write overlay when the view has
    /// one; a read view answers from the committed facts alone.
    fn scratch_wrote(&self, question: impl Fn(&WriteScratch) -> bool) -> bool {
        self.scratch
            .is_some_and(|scratch| question(&scratch.borrow()))
    }
}

/// The write overlay's catalog facts, read through
/// [`RedoOp::catalog_names`] — the one total derivation of the names an op
/// mentions — over the redo log, the one record every scratch write funnels
/// through. The redo keeps a name after a later op removes it, matching the
/// committed catalog's monotone contract.
impl WriteScratch {
    fn mentions(&self, wanted: CatalogName<'_>) -> bool {
        self.redo.mentions(wanted)
    }

    fn has_written_label(&self, label: &str) -> bool {
        self.mentions(CatalogName::Label(label))
    }

    fn has_written_rel_type(&self, rel_type: &str) -> bool {
        self.mentions(CatalogName::RelType(rel_type))
    }

    fn has_written_property_key(&self, key: &str) -> bool {
        self.mentions(CatalogName::PropertyKey(key))
    }
}

/// One coherent catalog capture (the pinned `SchemaSnapshot` when admitted,
/// else a single `base.schema_snapshot()` read) with the overlay's scratch
/// catalog ops folded onto it — shared by [`ExecGraph::index_facts`],
/// `SHOW INDEXES`, and the DDL conflict gates so indexes, constraints,
/// base-catalog commitment, and `ShowSchema` details cannot tear across
/// separate reads.
pub(crate) struct CapturedSchema {
    /// Names of indexes committed in the base catalog at capture time.
    pub(crate) committed_index_names: BTreeSet<String>,
    /// Effective stored catalog indexes (committed plus scratch overlay).
    pub(crate) indexes: Vec<IndexDef>,
    /// Effective stored catalog constraints (committed plus scratch overlay).
    pub(crate) constraints: Vec<ConstraintDef>,
    /// Show metadata with the scratch overlay replayed over this capture.
    pub(crate) show: ShowSchema,
}

impl CapturedSchema {
    /// Effective constraints (with enforced labels resolved from
    /// `derived_constraints`) derived from this single capture.
    pub(crate) fn effective_constraints(&self) -> Vec<ConstraintDef> {
        resolve_enforced_labels(
            self.constraints.clone(),
            &self.show.data.derived_constraints,
        )
    }
}

impl<'a> ExecGraph<'a> {
    /// Capture one coherent snapshot of the store's catalog state (the pinned
    /// `SchemaSnapshot` if admitted, else one `base.schema_snapshot()` read)
    /// and replay the overlay's scratch catalog ops onto it once.
    pub(crate) fn capture_schema(&self) -> Result<CapturedSchema> {
        // One admission boundary for the three catalog views (the pinned
        // snapshot the view carries, else the base's single capture): the
        // per-kind scratch folds and the show overlay replay over this one
        // capture, where separate reader calls could tear.
        let (committed_indexes, committed_constraints, mut show) = match self.schema {
            Some(schema) => (
                schema.indexes.clone(),
                schema.constraints.clone(),
                schema.show.clone(),
            ),
            None => {
                let snapshot = self.base.schema_snapshot();
                (snapshot.indexes, snapshot.constraints, snapshot.show)
            }
        };
        let committed_index_names = committed_indexes
            .iter()
            .map(|def| def.name.clone())
            .collect();
        let indexes = self.fold_named_indexes(committed_indexes);
        let constraints = self.fold_named_constraints(committed_constraints);
        if let Some(scratch) = self.scratch {
            crate::graph::apply_show_overlay(&mut show, scratch.borrow().redo.catalog_ops())?;
        }
        Ok(CapturedSchema {
            committed_index_names,
            indexes,
            constraints,
            show,
        })
    }

    /// The typed facts of every named index, resolved through the one
    /// [`IndexFacts`] precedence (detail, then backing constraint, then
    /// the legacy encoding) in the catalog's name order — the snapshot a
    /// statement-scoped index reader (the 03N95 dynamic-property
    /// detector) reads instead of re-spelling the chain over raw
    /// [`IndexDef`] rows.
    pub fn index_facts(&self) -> Result<Vec<IndexFacts>> {
        let captured = self.capture_schema()?;
        Ok(crate::redo::resolve_index_facts(
            &captured.indexes,
            &captured.show.data.index_details,
            &captured.constraints,
        ))
    }

    pub(crate) fn show_schema(&self) -> Result<ShowSchema> {
        // A view carrying an admitted `SchemaSnapshot` reads that pinned
        // theater. Schema-less views (`read`/`read_at`/`write`) fall back to
        // the live committed theater under its lock; those constructors are
        // documented as test/diagnostic or non-SHOW callers, and the
        // autocommit write path reaches `validate_constraints` while holding
        // the publication read guard, so the fallback cannot observe a torn
        // theater. Statement execution that must be admitted uses the
        // `_with_schema` constructors.
        let mut show = self
            .schema
            .map(|schema| schema.show.clone())
            .unwrap_or_else(|| self.base.capture_show_schema());
        if let Some(scratch) = self.scratch {
            crate::graph::apply_show_overlay(&mut show, scratch.borrow().redo.catalog_ops())?;
        }
        Ok(show)
    }

    /// The overlay fold [`Self::named_indexes`] and [`Self::named_constraints`]
    /// share (ADR-0172 §8): the committed (or admitted) definitions keyed by
    /// name, with the scratch's catalog ops replayed over them — `apply`
    /// upserts on a create and removes on a drop.
    fn named_defs<D: NamedDef>(
        &self,
        committed: Vec<D>,
        apply: impl Fn(&mut BTreeMap<String, D>, &RedoOp),
    ) -> Vec<D> {
        let mut map: BTreeMap<String, D> = committed
            .into_iter()
            .map(|d| (d.def_name().to_string(), d))
            .collect();
        if let Some(cell) = self.scratch {
            for op in cell.borrow().redo.catalog_ops() {
                apply(&mut map, op);
            }
        }
        map.into_values().collect()
    }

    /// The committed graph's read counter for one declared index
    /// (ADR-0957); the overlay holds no counters of its own.
    pub(crate) fn index_read_stats(
        &self,
        name: &str,
        kind: IndexKindSpec,
        relationship: bool,
        labels: &[String],
        properties: &[String],
    ) -> Option<IndexReadStats> {
        self.base
            .index_read_stats(name, kind, relationship, labels, properties)
    }

    /// Count one query the committed graph's fulltext index `name` served
    /// (ADR-0957); the overlay holds no counters of its own.
    pub(crate) fn record_fulltext_read(&self, name: &str) {
        self.base.record_fulltext_read(name);
    }

    pub fn named_indexes(&self) -> Vec<IndexDef> {
        let committed = self
            .schema
            .map(|s| s.indexes.clone())
            .unwrap_or_else(|| self.base.named_indexes());
        self.fold_named_indexes(committed)
    }

    /// The index fold of [`Self::named_indexes`], over an already-captured
    /// committed set — the piece [`Self::index_facts`] reuses so its one
    /// capture and the single reader agree.
    fn fold_named_indexes(&self, committed: Vec<IndexDef>) -> Vec<IndexDef> {
        self.named_defs(committed, |map, op| match op {
            RedoOp::CreateIndex {
                name,
                label,
                property,
            } => {
                map.insert(
                    name.clone(),
                    IndexDef {
                        name: name.clone(),
                        label: label.clone(),
                        property: property.clone(),
                    },
                );
            }
            RedoOp::DropIndex { name } => {
                map.remove(name);
            }
            _ => {}
        })
    }

    pub fn named_index(&self, name: &str) -> Option<IndexDef> {
        self.named_indexes().into_iter().find(|d| d.name == name)
    }

    /// The named constraint of that name — the [`ExecGraph::named_index`]
    /// twin, so a by-name existence probe reads one accessor instead of
    /// materializing the whole list and scanning it at each site.
    pub fn named_constraint(&self, name: &str) -> Option<ConstraintDef> {
        self.named_constraints()
            .into_iter()
            .find(|def| def.name == name)
    }

    pub fn named_index_by_schema(&self, label: &str, property: &str) -> Option<IndexDef> {
        self.named_indexes()
            .into_iter()
            .find(|d| crate::redo::holds_index_pair(d, label, property))
    }

    pub fn named_constraints(&self) -> Vec<ConstraintDef> {
        let committed = self
            .schema
            .map(|s| s.constraints.clone())
            .unwrap_or_else(|| self.base.named_constraints());
        self.fold_named_constraints(committed)
    }

    /// The constraint fold of [`Self::named_constraints`], over an
    /// already-captured committed set — the piece [`Self::index_facts`]
    /// reuses so its one capture and the single reader agree.
    fn fold_named_constraints(&self, committed: Vec<ConstraintDef>) -> Vec<ConstraintDef> {
        self.named_defs(committed, |map, op| {
            if let Some(def) = op.constraint_def() {
                map.insert(def.name.clone(), def);
            } else if let RedoOp::DropConstraint { name } = op {
                map.remove(name);
            }
        })
    }

    /// The named constraints with each row's enforced label resolved (see
    /// [`resolve_enforced_labels`]): the one effective-identity view every
    /// schema comparison reads (ADR-0450's legacy policy). Enforcement is
    /// separate: `validate_slice` resolves the label from the theater alone,
    /// the legacy-unenforced signal.
    pub(crate) fn effective_constraints(&self) -> Result<Vec<ConstraintDef>> {
        Ok(self.effective_constraints_in(&self.show_schema()?))
    }

    /// The same effective-identity view over an already-taken snapshot, for
    /// a gate that reads several views of one catalog state (the
    /// `CREATE CONSTRAINT` conflict gate) and must not take a second
    /// snapshot between them.
    pub(crate) fn effective_constraints_in(&self, show: &ShowSchema) -> Vec<ConstraintDef> {
        resolve_enforced_labels(self.named_constraints(), &show.data.derived_constraints)
    }

    /// Index DDL: create a standalone index, counted in
    /// `QueryStats::indexes_added` (ADR-0309).
    pub fn create_named_index(&self, name: String, label: String, property: String) -> Result<()> {
        self.push_schema_redo(
            RedoOp::CreateIndex {
                name,
                label,
                property,
            },
            |stats| stats.indexes_added += 1,
        )
    }

    /// Create the range index backing an index-backed constraint. It is
    /// part of that constraint, so it is not counted as an index (ADR-0309).
    pub(crate) fn create_backing_index(
        &self,
        name: String,
        label: String,
        property: String,
    ) -> Result<()> {
        self.push_schema_redo(
            RedoOp::CreateIndex {
                name,
                label,
                property,
            },
            |_| {},
        )
    }

    pub(crate) fn push_catalog_redo(&self, op: RedoOp) {
        self.scratch_mut().push_redo(op);
    }

    /// Index DDL: drop a standalone index, counted in
    /// `QueryStats::indexes_removed` (ADR-0309).
    pub fn drop_named_index(&self, name: String) -> Result<()> {
        self.push_schema_redo(RedoOp::DropIndex { name }, |stats| {
            stats.indexes_removed += 1
        })
    }

    /// Drop the backing index of a constraint being dropped; not counted as
    /// an index (ADR-0309).
    pub(crate) fn drop_backing_index(&self, name: String) -> Result<()> {
        self.push_schema_redo(RedoOp::DropIndex { name }, |_| {})
    }

    pub fn create_named_constraint(&self, def: ConstraintDef) -> Result<()> {
        self.push_schema_redo(RedoOp::create_constraint(def), |stats| {
            stats.constraints_added += 1
        })
    }

    pub fn drop_named_constraint(&self, name: String) -> Result<()> {
        self.push_schema_redo(RedoOp::DropConstraint { name }, |stats| {
            stats.constraints_removed += 1
        })
    }

    /// Append one schema op and count it where it is recorded, next to the
    /// mutation (the `writes.rs` accounting rule, ADR-0309).
    fn push_schema_redo(&self, op: RedoOp, count: impl FnOnce(&mut QueryStats)) -> Result<()> {
        let mut scratch = self.scratch_mut();
        count(&mut scratch.statement.stats);
        scratch.push_redo(op);
        Ok(())
    }
}

/// Fill each row's missing enforced label from the theater's
/// derived-constraint index — its historical source — through
/// [`crate::graph::resolve_enforced_label`], ADR-0450's one
/// legacy-resolution rule, mapped over the set.
fn resolve_enforced_labels(
    constraints: Vec<ConstraintDef>,
    derived: &BTreeMap<String, relate_model::Constraint>,
) -> Vec<ConstraintDef> {
    constraints
        .into_iter()
        .map(|mut def| {
            let twin_label = derived
                .get(&def.name)
                .and_then(|constraint| constraint.enforced_label.as_deref());
            crate::graph::resolve_enforced_label(&mut def, twin_label);
            def
        })
        .collect()
}
