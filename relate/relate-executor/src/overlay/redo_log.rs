//! The write scratch's redo log (ADR-0016) with the indexes over it
//! that ADR-0172 adds: the positions of its catalog ops (§8) and the
//! constraint-validation cursor (§1, ADR-0173) — plus the catalog
//! fingerprint the cursor's validations ran against (ADR-0174).
//!
//! Validation protocol (ADR-0173): read [`RedoLog::unvalidated`], classify
//! and check that slice, and call [`RedoLog::mark_validated`] with its end
//! only after the check returned `Ok`. A failed check leaves the slice
//! unvalidated, so checking the same log again fails again. The
//! fingerprint follows the same protocol: it is remembered only after a
//! validation returned `Ok` (ADR-0174).

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::Arc;

use relate_catalog::ConstraintDef;
use relate_core::{NodeId, PropertyMap};

use crate::hash_seed::IdMap;
use crate::redo::RedoOp;

/// In-log record. A create node is the common case and stays inline: id
/// plus two `Arc`s. Every other op, including catalog ops whose variants
/// make `RedoOp` 160 bytes, is boxed so a create does not reserve a
/// catalog-sized slot.
#[derive(Clone, Debug)]
enum LiveRedo {
    CreateNode {
        id: NodeId,
        labels: Arc<Vec<String>>,
        properties: Arc<PropertyMap>,
    },
    Other(Box<RedoOp>),
}

impl LiveRedo {
    fn from_op(op: RedoOp) -> Self {
        match op {
            RedoOp::CreateNode {
                id,
                labels,
                properties,
            } => Self::CreateNode {
                id,
                labels,
                properties,
            },
            other => Self::Other(Box::new(other)),
        }
    }

    fn to_op(&self) -> RedoOp {
        match self {
            Self::CreateNode {
                id,
                labels,
                properties,
            } => RedoOp::CreateNode {
                id: *id,
                labels: Arc::clone(labels),
                properties: Arc::clone(properties),
            },
            Self::Other(op) => RedoOp::clone(op),
        }
    }

    fn mentions(&self, wanted: crate::redo::CatalogName<'_>) -> bool {
        match self {
            // Create nodes stay inline. Their names are the labels and
            // property keys; reading them here avoids rebuilding the op.
            Self::CreateNode {
                labels, properties, ..
            } => match wanted {
                crate::redo::CatalogName::Label(name) => labels.iter().any(|label| label == name),
                crate::redo::CatalogName::RelType(_) => false,
                crate::redo::CatalogName::PropertyKey(name) => properties.contains_key(name),
            },
            Self::Other(op) => op.catalog_names().contains(&wanted),
        }
    }

    fn as_catalog_op(&self) -> Option<&RedoOp> {
        match self {
            Self::Other(op) if op.is_catalog() => Some(op.as_ref()),
            Self::CreateNode { .. } | Self::Other(_) => None,
        }
    }

    fn into_op(self) -> RedoOp {
        match self {
            Self::CreateNode {
                id,
                labels,
                properties,
            } => RedoOp::CreateNode {
                id,
                labels,
                properties,
            },
            Self::Other(op) => *op,
        }
    }
}

/// The constraint catalog one successful validation ran against
/// (ADR-0174): every constraint's definition and derived enforced label,
/// in constraint-name order (the `named_constraints()` order).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ValidatedCatalog {
    /// The effective definition per constraint, in name order (its enforced
    /// label is resolved into the row).
    entries: Vec<ConstraintDef>,
}

impl ValidatedCatalog {
    pub(crate) fn new(entries: Vec<ConstraintDef>) -> Self {
        Self { entries }
    }

    /// The names of this catalog's constraints that are new or changed
    /// (definition or enforced label) since `remembered` (ADR-0174):
    /// they join the next validation's recheck set. A constraint only in
    /// `remembered` was dropped; it cannot be violated and needs nothing.
    pub(crate) fn new_or_changed_since(&self, remembered: &Self) -> HashSet<String> {
        let before: std::collections::HashMap<&str, &ConstraintDef> = remembered
            .entries
            .iter()
            .map(|def| (def.name.as_str(), def))
            .collect();
        self.entries
            .iter()
            .filter(|def| before.get(def.name.as_str()).is_none_or(|old| *old != *def))
            .map(|def| def.name.clone())
            .collect()
    }
}

/// Validation watermark of the redo log: the validated prefix end and the
/// shared catalog snapshot (when a catalog validation has been recorded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ValidatedWatermark {
    end: usize,
    catalog: Option<Arc<ValidatedCatalog>>,
}

/// Cursor-restored validation and fold state.
#[derive(Clone, Debug, Default)]
struct RedoState {
    /// Validation cursor and catalog watermark; `None` until the first
    /// validation records a catalog or advances the cursor.
    validated: Option<ValidatedWatermark>,
    fold: FoldIndex,
}

/// Index entry for a still-foldable `CreateNode` in `ops`, tracking both its
/// slot index and the property-map bytes already billed into `FoldIndex::billed_map_bytes`.
#[derive(Clone, Copy, Debug)]
struct FoldTarget {
    idx: usize,
    billed: u64,
}

const fn fold_bucket_stride() -> u64 {
    (size_of::<NodeId>() + size_of::<FoldTarget>() + 1) as u64
}

/// Explicit lifecycle state machine for [`FoldIndex`]:
/// - `Empty`: no unsealed `CreateNode` exists yet (`SET`-only statements exit
///   `try_fold` in one branch without scanning `ops`).
/// - `Lazy { unsealed_start }`: at least one unsealed `CreateNode` exists at or
///   after `unsealed_start`, and no additive `SetNodeProp` has arrived yet
///   (no hashing or map inserts on `CREATE`-only statements).
/// - `Indexed`: `FoldIndex::nodes` holds the active foldable `CreateNode` slots
///   since the last seal.
///
/// Any retained `IdMap` capacity lives on `FoldIndex::nodes` and is priced by
/// [`FoldIndex::resident_bytes`] in every state (zero before the first fold).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FoldState {
    #[default]
    Empty,
    Lazy {
        unsealed_start: usize,
    },
    Indexed,
}

fn apply_fold_op(nodes: &mut IdMap<NodeId, FoldTarget>, idx: usize, live: &LiveRedo) {
    match live {
        LiveRedo::CreateNode { id, .. } => {
            nodes.insert(*id, FoldTarget { idx, billed: 0 });
        }
        LiveRedo::Other(op) => {
            if let Some(id) = op.retires_node_fold() {
                nodes.remove(&id);
            }
        }
    }
}

/// Pure index of still-foldable `CreateNode` slots in [`RedoLog::ops`],
/// tracking each target's slot index and billed property-map bytes.
/// Snapshotted whole inside [`RedoCursor`] before sealing so rollback
/// restores targets and billed bytes atomically.
#[derive(Clone, Debug, Default)]
struct FoldIndex {
    /// Active foldable `CreateNode` lifecycle (see [`FoldState`]).
    state: FoldState,
    /// Reusable `IdMap` buffer for active foldable `CreateNode` slots (see [`FoldState`]).
    nodes: IdMap<NodeId, FoldTarget>,
    /// Cumulative property-map heap bytes billed for folded `CreateNode` payloads.
    billed_map_bytes: u64,
}

/// Mutable handle to one active [`FoldTarget`] and its owning `FoldIndex`'s
/// byte tally, keeping the signed byte-update invariant inside [`FoldIndex`].
struct FoldSlot<'a> {
    target: &'a mut FoldTarget,
    billed_map_bytes: &'a mut u64,
}

impl FoldSlot<'_> {
    fn idx(&self) -> usize {
        self.target.idx
    }

    fn bill(&mut self, after: u64) {
        *self.billed_map_bytes = self
            .billed_map_bytes
            .saturating_sub(self.target.billed)
            .saturating_add(after);
        self.target.billed = after;
    }
}

impl FoldIndex {
    /// Clear active targets and return to [`FoldState::Empty`], keeping any
    /// retained `nodes` capacity in place.
    fn seal(&mut self) {
        self.nodes.clear();
        self.state = FoldState::Empty;
    }

    fn entry(&mut self, id: NodeId, ops: &[LiveRedo]) -> Option<FoldSlot<'_>> {
        match self.state {
            FoldState::Empty => return None,
            FoldState::Lazy { unsealed_start } => {
                for (offset, live) in ops[unsealed_start..].iter().enumerate() {
                    apply_fold_op(&mut self.nodes, unsealed_start + offset, live);
                }
                self.state = FoldState::Indexed;
            }
            FoldState::Indexed => {}
        }
        self.nodes.get_mut(&id).map(|target| FoldSlot {
            target,
            billed_map_bytes: &mut self.billed_map_bytes,
        })
    }

    /// Update the fold state for a newly appended `live` op at `idx`: record
    /// the first unsealed `CreateNode` lazily, or maintain `nodes` once folding
    /// is active.
    fn note_appended(&mut self, idx: usize, live: &LiveRedo) {
        match self.state {
            FoldState::Empty => {
                if matches!(live, LiveRedo::CreateNode { .. }) {
                    self.state = FoldState::Lazy {
                        unsealed_start: idx,
                    };
                }
            }
            FoldState::Lazy { .. } => {}
            FoldState::Indexed => apply_fold_op(&mut self.nodes, idx, live),
        }
    }

    fn resident_bytes(&self) -> u64 {
        crate::memory::id_map_heap(self.nodes.capacity(), fold_bucket_stride())
            + self.billed_map_bytes
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct RedoLog {
    ops: Vec<LiveRedo>,
    /// Ascending positions in `ops` of the catalog ops
    /// ([`RedoOp::is_catalog`]), so schema overlays replay only those.
    catalog: Vec<usize>,
    state: RedoState,
}

impl RedoLog {
    /// Attempt to fold an additive (`!value.is_null()`) `SetNodeProp` into its
    /// unsealed `CreateNode` in `self.ops`. Returns `None` when folded, or
    /// `Some(op)` to append. Null sets and `RemoveNodeProp` never fold so
    /// `RedoLog::mentions(PropertyKey)` preserves key mentions and later sets
    /// cannot reorder ahead of a removal.
    fn try_fold(&mut self, op: RedoOp) -> Option<RedoOp> {
        match op {
            RedoOp::SetNodeProp { id, key, value } if !value.is_null() => {
                let Some(mut slot) = self.state.fold.entry(id, &self.ops) else {
                    return Some(RedoOp::SetNodeProp { id, key, value });
                };
                let LiveRedo::CreateNode { properties, .. } = &mut self.ops[slot.idx()] else {
                    unreachable!("a fold target's slot is its CreateNode");
                };
                let props = Arc::make_mut(properties);
                props.insert(key, value);
                if relate_core::tokens::workspace_accounting() {
                    slot.bill(crate::workspace::created_property_delta(props));
                }
                None
            }
            other => Some(other),
        }
    }

    pub(super) fn push(&mut self, op: RedoOp) {
        let Some(op) = self.try_fold(op) else {
            return;
        };

        let is_catalog = op.is_catalog();
        let idx = self.ops.len();
        let live = LiveRedo::from_op(op);
        self.state.fold.note_appended(idx, &live);
        self.ops.push(live);
        if is_catalog {
            self.catalog.push(idx);
            self.state.fold.seal();
        }
    }

    /// Resident bytes of the redo log: op slots, the created-node fold index,
    /// and property maps owned in place via folding.
    pub(super) fn reserved_bytes(&self) -> u64 {
        crate::memory::vec_heap_exact(self.ops.capacity(), size_of::<LiveRedo>() as u64)
            + self.state.fold.resident_bytes()
    }

    pub(super) fn len(&self) -> usize {
        self.ops.len()
    }

    /// Hand over every op and reset the catalog positions and the cursor.
    pub(super) fn take(&mut self) -> Vec<RedoOp> {
        std::mem::take(self)
            .ops
            .into_iter()
            .map(LiveRedo::into_op)
            .collect()
    }

    /// The logged ops in commit order. Materialized for validation and
    /// batch commit; the resident log stays [`LiveRedo`].
    pub(super) fn materialize(&self) -> Vec<RedoOp> {
        self.ops.iter().map(LiveRedo::to_op).collect()
    }

    /// Whether any logged op mentions `wanted`. Create nodes are read in
    /// place; every other op is borrowed, so a catalog check does not
    /// rebuild the log.
    pub(super) fn mentions(&self, wanted: crate::redo::CatalogName<'_>) -> bool {
        self.ops.iter().any(|live| live.mentions(wanted))
    }

    /// The catalog ops, in log order (ADR-0172 §8).
    pub(super) fn catalog_ops(&self) -> impl Iterator<Item = &RedoOp> {
        self.catalog
            .iter()
            .filter_map(|&i| self.ops[i].as_catalog_op())
    }

    /// The last ontology op in the log, in commit order (ADR-0667): the
    /// pending document state the ontology readers overlay on the
    /// committed capture — the statement's or transaction's own last
    /// `set`/`drop` outranks the capture, exactly as the commit pipeline's
    /// last-op-wins rule. `None` when the log holds no ontology op. Read
    /// in place: only the last op is classified, never the log rebuilt.
    pub(super) fn last_ontology_op(&self) -> Option<crate::redo::OntologyOp<'_>> {
        self.ops.iter().rev().find_map(|live| match live {
            LiveRedo::Other(op) => op.ontology_op(),
            LiveRedo::CreateNode { .. } => None,
        })
    }

    /// The ops at or after `from`, materialized. `None` when `from` is past
    /// the end — a broken cursor, never an empty read: the one caller (the
    /// commit-cap tally) refuses it, because reading it as nothing would
    /// silently undercount. `from == len` is an ordinary empty delta.
    ///
    /// Reads never advance the fold floor: the immutability frontier is
    /// sealed exclusively by mutating boundaries ([`Self::cursor`],
    /// [`Self::mark_validated`], and catalog ops).
    pub(super) fn ops_since(&self, from: usize) -> Option<Vec<RedoOp>> {
        (from <= self.ops.len()).then(|| self.ops[from..].iter().map(LiveRedo::to_op).collect())
    }

    /// The ops appended after `cursor` — the ones a rollback to it would drop.
    /// The cursor's position is always within the live vec (it came from this
    /// log, which only grows between a cursor and its [`Self::restore_cursor`]),
    /// so the read never refuses.
    pub(super) fn ops_after(&self, cursor: &RedoCursor) -> Vec<RedoOp> {
        self.ops_since(cursor.len)
            .expect("a rollback cursor is within the live redo log")
    }

    fn validated_end(&self) -> usize {
        self.state.validated.as_ref().map_or(0, |wm| wm.end)
    }

    /// The ops appended since the last [`Self::mark_validated`], and the log
    /// position just past them: the `end` to mark once they validate.
    pub(super) fn unvalidated(&self) -> (Vec<RedoOp>, usize) {
        let end = self.validated_end();
        debug_assert!(
            end <= self.ops.len(),
            "validation cursor {end} past the redo log ({} ops)",
            self.ops.len()
        );
        (
            self.ops[end..].iter().map(LiveRedo::to_op).collect(),
            self.ops.len(),
        )
    }

    /// Advance the validation cursor to `end`, a position
    /// [`Self::unvalidated`] returned, after that slice validated `Ok`.
    pub(super) fn mark_validated(&mut self, end: usize) {
        let prev = self.validated_end();
        debug_assert!(
            prev <= end && end <= self.ops.len(),
            "mark_validated({end}) outside {prev}..={}",
            self.ops.len()
        );
        match &mut self.state.validated {
            Some(wm) => wm.end = end,
            None => {
                self.state.validated = Some(ValidatedWatermark { end, catalog: None });
            }
        }
        self.state.fold.seal();
    }

    /// The catalog the last successful validation ran against (ADR-0174).
    pub(super) fn validated_catalog(&self) -> Option<&ValidatedCatalog> {
        self.state.validated.as_ref()?.catalog.as_deref()
    }

    /// Remember `catalog` as what the scratch's validations have checked,
    /// after one returned `Ok` (ADR-0174) — the validate-then-mark
    /// protocol of [`Self::mark_validated`].
    pub(super) fn remember_validated_catalog(&mut self, catalog: ValidatedCatalog) {
        let catalog = Some(Arc::new(catalog));
        match &mut self.state.validated {
            Some(wm) => wm.catalog = catalog,
            None => {
                self.state.validated = Some(ValidatedWatermark { end: 0, catalog });
            }
        }
    }

    /// Cursor a rollback restores. The op vec stays with the live log so a
    /// failed `CALL { … } IN TRANSACTIONS` batch does not keep a second
    /// copy — and so per-batch capture is O(1) in the accumulated ops, not
    /// a quadratic by-value copy on the no-sink path where each batch
    /// re-captures over an ever-growing log. `catalog` positions are ascending
    /// in `ops`, so [`Self::restore_cursor`] truncates them in place by `len`.
    pub(super) fn cursor(&mut self) -> RedoCursor {
        let prev_state = self.state.clone();
        self.state.fold.seal();
        RedoCursor {
            len: self.ops.len(),
            state: prev_state,
        }
    }

    /// Drop ops appended after `cursor` and put the catalog index and
    /// validation mark back. Id allocation is not part of the log. The
    /// truncation's size is deliberately not reported: the rollback image
    /// already holds the scratch's applied-change count
    /// ([`super::scratch::StatementState`]), so nothing derives it from the
    /// cursor again.
    pub(super) fn restore_cursor(&mut self, cursor: RedoCursor) {
        assert!(
            cursor.len <= self.ops.len(),
            "rollback cursor {} past the redo log ({} ops)",
            cursor.len,
            self.ops.len()
        );
        self.ops.truncate(cursor.len);
        self.state = cursor.state;
        let keep_catalog = self.catalog.partition_point(|&pos| pos < cursor.len);
        self.catalog.truncate(keep_catalog);
    }
}

/// Pre-batch redo position. Owned separately from [`RedoLog::ops`] so
/// restoring it truncates the live log and catalog index in place in O(1) capture.
#[derive(Clone, Debug)]
pub(super) struct RedoCursor {
    len: usize,
    state: RedoState,
}

#[cfg(test)]
mod tests;
