//! The runtime half of batched bulk writes (ADR-0209): the snapshotted
//! target space, the cursor, the budgeted loop, and [`BulkWrite`]'s
//! phase-1/phase-2 methods. Plan analysis lives in [`super`].

use std::collections::{BTreeMap, HashSet};

use relate_core::{NodeId, RelId, Result, Value};
use relate_ir::Direction;

use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::super::create::create_patterns;
use super::super::write::{apply_removes, apply_sets};
use super::super::write_boundary::{close_boundary, Boundary};
use super::{BulkKind, BulkWrite, FactorSource};

/// Cancellation-check cadence of the budgeted loop: the token is polled
/// once per this many steps.
const CANCEL_CHECK_STRIDE: u64 = 1024;

/// One deduplicated `DELETE` target. The node/relationship distinction
/// is the variant, keeping the two id namespaces apart; a node's `work`
/// estimate is 1 + incident-degree, a relationship's is uniformly 1.
#[derive(Debug, Clone, Copy)]
pub(super) enum BulkEntity {
    Node { id: NodeId, work: u64 },
    Rel { id: RelId },
}

impl BulkEntity {
    fn work(&self) -> u64 {
        match self {
            Self::Node { work, .. } => *work,
            Self::Rel { .. } => 1,
        }
    }

    /// Delete this entity on `view` (`detach` for a node) and return the
    /// work the delete consumed — the entity's own operation and its
    /// price in one match over the two kinds, so a new variant cannot
    /// grow one without the other.
    fn delete(&self, view: &ExecGraph<'_>, detach: bool) -> u64 {
        match self {
            Self::Node { id, work } => {
                view.delete_node(*id, detach);
                *work
            }
            Self::Rel { id } => {
                view.delete_rel(*id);
                1
            }
        }
    }
}

/// The snapshotted target space plus the write payload it drives. Each
/// variant carries everything its execution arm needs, so there is no
/// kind/targets pairing to get wrong.
#[derive(Debug)]
pub(super) enum TargetsInner {
    /// `DELETE`: deduplicated entities in id order, relationships before
    /// nodes — the clause's own whole-clause order (ADR-0676).
    Delete {
        detach: bool,
        entities: Vec<BulkEntity>,
    },
    /// The row-driven writes (`SET`, `REMOVE`, `CREATE`): one sorted id
    /// vector per factor whose cartesian product is the row space (never
    /// materialized), beside the payload that applies one row.
    Rows {
        factors: Vec<Vec<i64>>,
        payload: RowPayload,
    },
}

/// The per-row write a row-driven bulk flavor applies to one row of its
/// factor product.
#[derive(Debug)]
pub(super) enum RowPayload {
    /// `SET`.
    Set(Vec<relate_ir::SetItem>),
    /// `REMOVE`.
    Remove(Vec<relate_ir::RemoveItem>),
    /// `CREATE`.
    Create(Vec<relate_ir::PathPattern>),
}

/// The snapshotted target identity space of a [`BulkWrite`] (phase 1).
/// Opaque: the only public fact is [`BulkTargets::total_work`].
#[derive(Debug)]
pub struct BulkTargets(TargetsInner);

/// The row-space size of a batched write: the product of the factor id
/// sets — one empty factor empties the whole space (issue 77). The one
/// spelling both the threshold estimate and the `DELETE` guard read.
fn factor_space_len(factor_ids: &[Vec<i64>]) -> u64 {
    factor_ids
        .iter()
        .map(|ids| ids.len() as u64)
        .fold(1u64, u64::saturating_mul)
}

impl RowPayload {
    /// Apply one row-driven variant's write to `row` — the one payload
    /// [`BulkWrite::execute_chunk`]'s row-space arm runs through
    /// [`BulkWrite::run_row_space`] regardless of which flavor it is
    /// (stellar F-5-3).
    fn apply_row(
        &self,
        view: &ExecGraph<'_>,
        row: &mut Row,
        params: &BTreeMap<String, Value>,
    ) -> Result<()> {
        match self {
            RowPayload::Set(items) => apply_sets(view, row, items, params),
            RowPayload::Remove(items) => apply_removes(view, row, items, params),
            RowPayload::Create(patterns) => create_patterns(view, row, patterns, params),
        }
    }
}

impl BulkTargets {
    /// The estimated touched-entity count used against the batching
    /// threshold: entity count plus incident relationships for `DELETE`,
    /// the factor product for the row-driven writes.
    pub fn total_work(&self) -> u64 {
        match &self.0 {
            TargetsInner::Delete { entities, .. } => entities
                .iter()
                .map(BulkEntity::work)
                .fold(0u64, u64::saturating_add),
            TargetsInner::Rows { factors, .. } => factor_space_len(factors),
        }
    }
}

/// Cursor into the target space: the next entity index (`DELETE`) or
/// combination index (row-driven writes) to process.
#[derive(Debug, Default)]
pub struct BulkCursor {
    next: u64,
}

/// The budgeted loop both phase-2 arms share: cancel-check every
/// [`CANCEL_CHECK_STRIDE`] steps, advance the cursor, accumulate the
/// work `step` reports, and stop once `budget` work units are spent or
/// the `total`-sized space is exhausted. Returns `true` when the space
/// is exhausted.
fn run_budgeted(
    view: &ExecGraph<'_>,
    cursor: &mut BulkCursor,
    total: u64,
    budget: u64,
    mut step: impl FnMut(u64) -> Result<u64>,
) -> Result<bool> {
    let mut spent = 0u64;
    while cursor.next < total {
        if cursor.next.is_multiple_of(CANCEL_CHECK_STRIDE) {
            view.check_cancelled()?;
        }
        let work = step(cursor.next)?;
        cursor.next += 1;
        spent = spent.saturating_add(work);
        if spent >= budget {
            break;
        }
    }
    Ok(cursor.next >= total)
}

impl BulkWrite {
    /// Phase 1: snapshot the matched entity id space at `snapshot_ts`.
    /// Returns `Ok(None)` when the catalog holds any constraint: batched
    /// commits validate per batch, so constrained catalogs keep the
    /// unbatched atomic path (ADR-0209 §1). A non-`DETACH` node delete
    /// preflights `DeleteConnectedNode` across every target here, before
    /// the first batch commits.
    pub fn collect_targets(&self, graph: &Graph, snapshot_ts: u64) -> Result<Option<BulkTargets>> {
        if !graph.named_constraints().is_empty() {
            return Ok(None);
        }
        let view = ExecGraph::read_at(graph, snapshot_ts);
        let mut factors = Vec::with_capacity(self.factors.len());
        for factor in &self.factors {
            let ids = match &factor.source {
                // Labeled/typed factors go through the interned-id
                // probes; only the untyped/unlabeled factors pay a full
                // sweep.
                FactorSource::Nodes { labels } if !labels.is_empty() => {
                    let mut sets: Vec<Vec<NodeId>> = labels
                        .iter()
                        .map(|label| graph.node_ids_with_label_at(label, snapshot_ts))
                        .collect();
                    sets.sort_by_key(Vec::len);
                    let (smallest, rest) = sets.split_first().expect("non-empty labels");
                    let rest: Vec<HashSet<NodeId>> = rest
                        .iter()
                        .map(|ids| ids.iter().copied().collect())
                        .collect();
                    smallest
                        .iter()
                        .copied()
                        .filter(|id| rest.iter().all(|set| set.contains(id)))
                        .collect()
                }
                FactorSource::Nodes { .. } => view.all_node_ids(),
                FactorSource::Rels { types } if !types.is_empty() => {
                    let mut ids: Vec<RelId> = types
                        .iter()
                        .flat_map(|rel_type| graph.rel_ids_of_type_at(rel_type, snapshot_ts))
                        .collect();
                    ids.sort_unstable();
                    ids.dedup();
                    ids
                }
                FactorSource::Rels { .. } => view.all_rel_ids(),
            };
            factors.push(ids);
        }
        let inner = match &self.kind {
            BulkKind::Delete { detach, targets } => {
                self.collect_delete_targets(&view, *detach, targets, &factors)?
            }
            BulkKind::Set { items } => TargetsInner::Rows {
                factors,
                payload: RowPayload::Set(items.clone()),
            },
            BulkKind::Remove { items } => TargetsInner::Rows {
                factors,
                payload: RowPayload::Remove(items.clone()),
            },
            BulkKind::Create { patterns } => TargetsInner::Rows {
                factors,
                payload: RowPayload::Create(patterns.clone()),
            },
        };
        Ok(Some(BulkTargets(inner)))
    }

    /// The `DELETE` target space: gather the ids of the factors the
    /// `DELETE` names (deduplicated across the possibly cross-product
    /// row space — deleting an entity is idempotent, so each id is
    /// processed once), preflight `DeleteConnectedNode` for a
    /// non-`DETACH` delete, and estimate each entity's work.
    pub(super) fn collect_delete_targets(
        &self,
        view: &ExecGraph<'_>,
        detach: bool,
        targets: &HashSet<String>,
        factor_ids: &[Vec<i64>],
    ) -> Result<TargetsInner> {
        let mut node_ids: Vec<NodeId> = Vec::new();
        let mut rel_ids: Vec<RelId> = Vec::new();
        // The row space is the cross product of ALL factors, named or
        // not: one empty factor empties it, so the DELETE deletes
        // nothing (issue 77) — the same `factor_space_len` product the
        // row-driven arms' `total_work` charges (the DELETE arm sums
        // entity work and never sees the row space, so this guard is
        // the empty-factor fact's one home on this path).
        if factor_space_len(factor_ids) == 0 {
            return Ok(TargetsInner::Delete {
                detach,
                entities: Vec::new(),
            });
        }
        // The ids are positional, one list per factor in `self.factors`
        // order (built by `collect_targets`); state the pairing once so
        // a disagreeing caller fails loudly instead of `zip` truncating
        // to the shorter side.
        assert_eq!(
            self.factors.len(),
            factor_ids.len(),
            "bulk DELETE pairs each factor with exactly one id list: {} factors, {} id lists",
            self.factors.len(),
            factor_ids.len(),
        );
        for (factor, ids) in self.factors.iter().zip(factor_ids) {
            if !targets.contains(&factor.var) {
                continue;
            }
            match factor.source {
                FactorSource::Nodes { .. } => node_ids.extend_from_slice(ids),
                FactorSource::Rels { .. } => rel_ids.extend_from_slice(ids),
            }
        }
        node_ids.sort_unstable();
        node_ids.dedup();
        rel_ids.sort_unstable();
        rel_ids.dedup();
        if !detach {
            // Preflight the DeleteConnectedNode error before the first
            // batch commits, keeping the statement atomic for this error
            // while no concurrent writer adds a relationship after this
            // snapshot. The preflight is exact, not an eager form of the
            // commit-time check (ADR-0760): an eligible non-`DETACH`
            // delete names nodes only, so nothing later in the statement
            // can delete a relationship that would repair the node.
            view.require_unconnected(node_ids.iter().copied())?;
        }
        let mut entities = Vec::with_capacity(node_ids.len() + rel_ids.len());
        entities.extend(rel_ids.into_iter().map(|id| BulkEntity::Rel { id }));
        for id in node_ids {
            let work = if detach {
                1u64.saturating_add(view.adj_len(id, Direction::Both) as u64)
            } else {
                1
            };
            entities.push(BulkEntity::Node { id, work });
        }
        Ok(TargetsInner::Delete { detach, entities })
    }

    /// Phase 2: apply up to `budget` work units starting at `cursor` on
    /// the caller's write view (which carries the cancellation token).
    /// Returns `true` when the target space is exhausted. The caller
    /// commits the view's scratch per chunk.
    pub fn execute_chunk(
        &self,
        view: &ExecGraph<'_>,
        targets: &BulkTargets,
        cursor: &mut BulkCursor,
        budget: u64,
        params: &BTreeMap<String, Value>,
    ) -> Result<bool> {
        let _membership_index = crate::eval::MembershipIndexGuard::enter();
        let done = match &targets.0 {
            TargetsInner::Delete { detach, entities } => {
                let detach = *detach;
                run_budgeted(view, cursor, entities.len() as u64, budget, |i| {
                    Ok(entities[i as usize].delete(view, detach))
                })?
            }
            TargetsInner::Rows { factors, payload } => {
                self.run_row_space(view, factors, cursor, budget, |view, row| {
                    payload.apply_row(view, row, params)
                })?
            }
        };
        // Each chunk commits on its own and takes no statement boundary,
        // so it closes the write boundary at its chunk scope here, over
        // its own redo slice — the boundary family's one ordered home.
        close_boundary(view, Boundary::Chunk)?;
        Ok(done)
    }

    /// The scaffold every row-driven write flavor shares: budgeted walk of
    /// the factor product, one executed combination per step; only the
    /// per-row write differs.
    fn run_row_space(
        &self,
        view: &ExecGraph<'_>,
        factors: &[Vec<i64>],
        cursor: &mut BulkCursor,
        budget: u64,
        write: impl Fn(&ExecGraph<'_>, &mut Row) -> Result<()>,
    ) -> Result<bool> {
        // The row space it iterates is the factor product — the same
        // canonical length `BulkTargets::total_work` charges for the
        // `Rows` variant.
        run_budgeted(view, cursor, factor_space_len(factors), budget, |combo| {
            self.execute_combo(view, factors, combo, &write)?;
            Ok(1)
        })
    }

    /// One combination of the factor product: decode the flat index into
    /// per-factor ids (last factor varies fastest, matching the engine's
    /// nested-match row order), bind every factor variable to the entity's
    /// fresh value at this chunk's snapshot, and run the write clause
    /// through the same per-row logic (`write`) the unbatched dispatch
    /// uses.
    fn execute_combo(
        &self,
        view: &ExecGraph<'_>,
        factors: &[Vec<i64>],
        combo: u64,
        write: impl FnOnce(&ExecGraph<'_>, &mut Row) -> Result<()>,
    ) -> Result<()> {
        let mut row = Row::new();
        let mut rest = combo;
        for (factor, ids) in self.factors.iter().zip(factors).rev() {
            let id = ids[(rest % ids.len() as u64) as usize];
            rest /= ids.len() as u64;
            let value = match factor.source {
                FactorSource::Nodes { .. } => view.node(id).map(Value::from_node),
                FactorSource::Rels { .. } => view.rel(id).map(Value::from_relationship),
            };
            // A concurrently deleted entity voids its combinations: the
            // optimistic conflict check already rejected overlapping
            // writes where it can; skipping keeps the target snapshot's
            // surviving space exact.
            let Some(value) = value else {
                return Ok(());
            };
            row.insert(factor.var.clone(), value);
        }
        write(view, &mut row)
    }
}
