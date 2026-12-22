//! Pre-statement and per-batch rollback images for [`WriteScratch`].

use std::collections::HashSet;

use relate_core::Result;

use crate::graph::EntityId;
use crate::overlay::redo_log::RedoCursor;
use crate::redo::RedoOp;

use super::{PerBatchState, StatementState, WriteScratch};

impl WriteScratch {
    /// Capture a [`ScratchCheckpoint`]: the transaction-spanning batch state
    /// (the one embedded [`PerBatchState`] capture), the statement-spanning
    /// [`StatementState`] (its ADR-0309 counters **and** its applied-change
    /// count, so a rolled-back batch restores both), and the redo log
    /// positionally — a cursor, not a second op vec — so per-batch capture is
    /// O(1) in the accumulated ops (a by-value copy would be quadratic on the
    /// no-sink path, where each batch re-captures over an ever-growing log).
    /// Id allocators stay on the live scratch so a rolled-back batch does not
    /// hand the same id out again; they are not part of the image.
    ///
    /// The pipelined write batch does not use this: its per-statement rollback
    /// is [`Self::mark_statement`], which the batch's CREATE-only eligibility
    /// rule makes exact at O(statement) instead of O(batch).
    pub fn checkpoint(&mut self) -> ScratchCheckpoint {
        ScratchCheckpoint {
            batch: self.batch.clone(),
            statement: self.statement.clone(),
            redo: self.redo.cursor(),
        }
    }

    /// Roll back to a captured [`Self::checkpoint`]: the per-batch state and
    /// the statement-spanning state restores as one, and the redo log truncates
    /// to its captured position (the live log's ops stay with the live log).
    /// Because the applied-change count rides the restored [`StatementState`],
    /// a batch that rolled back applied nothing — a statement whose every batch
    /// failed is still a zero-effect write (ADR-0402 Decision 2) — and the
    /// restore never has to derive that from how many ops the truncation
    /// dropped.
    pub fn restore(&mut self, checkpoint: ScratchCheckpoint) {
        self.batch = checkpoint.batch;
        self.statement = checkpoint.statement;
        self.redo.restore_cursor(checkpoint.redo);
        self.catalog_epoch += 1;
        self.sync_workspace_best_effort();
    }

    /// Pre-statement mark for the pipelined write batch (ADR-0642): the redo
    /// cursor and the statement-spanning state as of the statement's entry.
    /// Cheap by construction — O(statement), never a copy of the batch image —
    /// because the batch admits only CREATE-only statements, so the entries a
    /// failed statement can have added are exactly the ids its own
    /// [`StatementState::created_nodes`] / `created_rels` recorded at the redo
    /// funnel.
    pub fn mark_statement(&mut self) -> StatementMark {
        StatementMark {
            redo: self.redo.cursor(),
            statement: self.statement.clone(),
        }
    }

    /// Roll back to a [`Self::mark_statement`]: drop the entities the failed
    /// statement created, truncate the redo to the mark's cursor and put the
    /// statement-spanning state back. The batch's other entries — the earlier
    /// statements' rows — are untouched, so a failing batched statement loses
    /// only its own writes.
    ///
    /// The lazy equality indexes keep their postings for the dropped ids: they
    /// are additions-only supersets every seek re-verifies on its view
    /// (ADR-0172 §3), which is the same state a delete leaves behind.
    ///
    /// A redo this mark cannot invert is refused, not half-applied: the
    /// statement's entries stay where they are and the caller fails the batch,
    /// so a rollback that could not finish never leaves partial writes to be
    /// committed with the batch — the durability lie the batch's whole
    /// failure contract exists to avoid.
    pub fn rollback_statement(&mut self, mark: StatementMark) -> Result<()> {
        // The batch admits CREATE-only statements, so the only non-create ops
        // a statement appends are the property defaults and label changes the
        // engine makes for the entities it just created — and dropping those
        // entities undoes those ops with them. Anything else is a redo this
        // mark cannot invert.
        let created: HashSet<EntityId> = self
            .statement
            .created_nodes
            .iter()
            .map(|id| EntityId::Node(*id))
            .chain(
                self.statement
                    .created_rels
                    .iter()
                    .map(|id| EntityId::Rel(*id)),
            )
            .collect();
        for op in self.redo.ops_after(&mark.redo) {
            if !invertible_by_dropping_creates(&op, &created) {
                return Err(relate_core::Error::storage(
                    "a batched statement's redo holds an op its rollback cannot invert",
                ));
            }
        }
        let created_rels = std::mem::take(&mut self.statement.created_rels);
        let created_nodes = std::mem::take(&mut self.statement.created_nodes);
        // The bulk adjacency pass before the per-entity undo: one retain per
        // map, never a scan per dropped id.
        self.batch.drop_adjacency(&created_rels);
        for id in created_rels {
            self.batch.uncreate_rel(id);
        }
        for id in created_nodes {
            self.batch.uncreate_node(id);
        }
        self.redo.restore_cursor(mark.redo);
        self.catalog_epoch += 1;
        self.statement = mark.statement;
        self.sync_workspace_best_effort();
        Ok(())
    }
}

/// Whether dropping the statement's created entities undoes `op`: a create is
/// the entity itself, and a property or label op is undone by the same drop
/// when it names one of them — which is the only target a CREATE-only
/// statement's defaults can reach.
pub(crate) fn invertible_by_dropping_creates(op: &RedoOp, created: &HashSet<EntityId>) -> bool {
    match op {
        RedoOp::CreateNode { .. } | RedoOp::CreateRel { .. } => true,
        RedoOp::SetNodeProp { id, .. }
        | RedoOp::RemoveNodeProp { id, .. }
        | RedoOp::AddLabels { id, .. }
        | RedoOp::RemoveLabels { id, .. } => created.contains(&EntityId::Node(*id)),
        RedoOp::SetRelProp { id, .. } | RedoOp::RemoveRelProp { id, .. } => {
            created.contains(&EntityId::Rel(*id))
        }
        RedoOp::DeleteNode { .. }
        | RedoOp::DeleteRel { .. }
        | RedoOp::CreateIndex { .. }
        | RedoOp::DropIndex { .. }
        | RedoOp::CreateConstraint { .. }
        | RedoOp::DropConstraint { .. }
        | RedoOp::CatalogIndexDetail { .. }
        | RedoOp::CatalogDerivedConstraint { .. }
        | RedoOp::PutDatabase { .. }
        | RedoOp::DropDatabase { .. }
        | RedoOp::PutGraphType { .. }
        | RedoOp::SetCurrentGraphType { .. }
        | RedoOp::PullIdentityPut { .. }
        | RedoOp::OntologySet { .. }
        | RedoOp::OntologyDrop { .. } => false,
    }
}

/// The pipelined write batch's pre-statement rollback image
/// ([`WriteScratch::mark_statement`]): the redo cursor and the
/// statement-spanning state as of the statement's entry. Opaque to the facade,
/// which marks once per batched statement and rolls back when it fails.
pub struct StatementMark {
    redo: RedoCursor,
    statement: StatementState,
}

/// Rollback image of a [`WriteScratch`]: its two state halves — the per-batch
/// state (via the one embedded capture) and the statement-spanning state
/// ([`StatementState`]: counters and applied count as of the capture) — plus
/// the redo log's positional cursor. Cloning the maps is shallow once node and
/// relationship payloads are `Arc`s; the redo ops stay with the live log, and
/// the id allocators are not captured (they never roll back).
///
/// Opaque to the facade, which captures one per `CALL { … } IN TRANSACTIONS`
/// batch and restores it when that batch fails. Its clone is O(batch), so it
/// is a per-batch image — never a per-statement one ([`StatementMark`]).
pub struct ScratchCheckpoint {
    batch: PerBatchState,
    statement: StatementState,
    redo: RedoCursor,
}
