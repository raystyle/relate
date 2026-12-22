use super::*;
use crate::redo::PullKind;

#[derive(Clone, Copy)]
enum ReplayClose {
    Commit,
    Abort,
}

struct ReplayGuard<'a> {
    graph: &'a Graph,
    commit_ts: u64,
    close: ReplayClose,
}

impl<'a> ReplayGuard<'a> {
    fn enter(graph: &'a Graph, commit_ts: u64) -> Result<Self> {
        graph.begin_replay(commit_ts)?;
        Ok(Self {
            graph,
            commit_ts,
            close: ReplayClose::Abort,
        })
    }

    fn commit(mut self) {
        self.close = ReplayClose::Commit;
    }
}

impl Drop for ReplayGuard<'_> {
    fn drop(&mut self) {
        match self.close {
            ReplayClose::Commit => self.graph.end_write(self.commit_ts),
            ReplayClose::Abort => self.graph.abort_write_at(self.commit_ts),
        }
    }
}

impl Graph {
    pub fn apply_redo(&self, ops: Vec<RedoOp>, commit_ts: u64) -> Result<()> {
        self.validate_redo_applicability(&ops, commit_ts)?;
        self.apply_redo_inner(ops, commit_ts, None)
    }

    /// Apply preflighted `ops` at `commit_ts` and, when `pin` is `Some`,
    /// advance that snapshot pin to `commit_ts` right after publication and
    /// before commit-time relationship and label reclamation.
    ///
    /// Internal commit-pipeline seam: the caller must already have validated
    /// the group with [`Graph::validate_redo_group_applicability`] under the
    /// WAL mutex and publication boundary, and any caller passing `Some(pin)`
    /// (`CALL … IN TRANSACTIONS`) must rebase its `WriteScratch::snapshot_ts`
    /// to `commit_ts` before any further read.
    #[doc(hidden)]
    pub fn apply_redo_preflighted(
        &self,
        ops: Vec<RedoOp>,
        commit_ts: u64,
        pin: Option<PinHandle>,
    ) -> Result<()> {
        // Group ops were already validated before WAL append under the WAL
        // mutex and publication lock; re-check only that `commit_ts` still
        // advances and that the pin handle is live.
        redo_preflight::check_commit_ts_advances(commit_ts, self.commit_ts())?;
        if let Some(pin) = pin {
            self.validate_pin_advance(pin)?;
        }
        self.apply_redo_inner(ops, commit_ts, pin)
    }

    /// Replay historical WAL under the old admission policy, preserving unknown
    /// enforcement as legacy rather than inventing a typed checkpoint image.
    #[doc(hidden)]
    pub fn apply_replayed_redo(&self, ops: Vec<RedoOp>, commit_ts: u64) -> Result<()> {
        self.validate_legacy_redo(&ops, commit_ts)?;
        let legacy_created = ops
            .iter()
            .any(|op| matches!(op, RedoOp::CreateConstraint { .. }));
        self.apply_redo_inner(ops, commit_ts, None)?;
        if legacy_created {
            self.mark_legacy_unenforced();
        }
        Ok(())
    }

    fn apply_redo_inner(
        &self,
        ops: Vec<RedoOp>,
        commit_ts: u64,
        advance_pin: Option<PinHandle>,
    ) -> Result<()> {
        let guard = ReplayGuard::enter(self, commit_ts)?;
        // ADR-0850: the commit's relationship deletes are collected for
        // the reclaim pass below. Replay takes it too: a replayed
        // delete's chain is dead at the replay's own horizon, and
        // reclaiming it keeps a WAL-replayed adjacency identical to the
        // live writer's (and to a checkpoint rebuild's).
        let mut deleted = Vec::new();
        for op in ops {
            match op {
                RedoOp::CreateNode {
                    id,
                    labels,
                    properties,
                } => {
                    // Move the typed fields in — the caller consumed the WAL
                    // borrow before apply, so no clone is needed (ADR-0078).
                    self.install_node(
                        id,
                        std::sync::Arc::unwrap_or_clone(labels),
                        std::sync::Arc::unwrap_or_clone(properties).into(),
                    )?;
                }
                RedoOp::CreateRel {
                    id,
                    start,
                    end,
                    rel_type,
                    properties,
                } => {
                    self.install_rel(
                        id,
                        start,
                        end,
                        rel_type,
                        std::sync::Arc::unwrap_or_clone(properties).into(),
                    )?;
                }
                RedoOp::DeleteNode { id } => {
                    self.delete_node(id, true)?;
                    self.drop_pull_identity(PullKind::Node, id);
                }
                RedoOp::DeleteRel { id } => {
                    self.delete_rel(id);
                    self.drop_pull_identity(PullKind::Rel, id);
                    deleted.push(id);
                }
                RedoOp::SetNodeProp { id, key, value } => {
                    self.set_property_node(id, &key, value)?;
                }
                RedoOp::RemoveNodeProp { id, key } => {
                    self.set_property_node(id, &key, Value::Null)?;
                }
                RedoOp::SetRelProp { id, key, value } => {
                    self.set_property_rel(id, &key, value)?;
                }
                RedoOp::RemoveRelProp { id, key } => {
                    self.set_property_rel(id, &key, Value::Null)?;
                }
                RedoOp::AddLabels { id, labels } => {
                    self.add_labels(id, &labels);
                }
                RedoOp::RemoveLabels { id, labels } => {
                    self.remove_labels(id, &labels);
                }
                RedoOp::CreateIndex {
                    name,
                    label,
                    property,
                } => {
                    // ADR-0687: schema DDL moves the full-invalidation
                    // epoch — no token footprint describes an index.
                    self.note_schema_change();
                    self.install_named_index(IndexDef {
                        name,
                        label,
                        property,
                    })?;
                }
                RedoOp::DropIndex { name } => {
                    self.note_schema_change();
                    self.drop_named_index(&name);
                }
                RedoOp::CreateConstraint {
                    name,
                    relationship,
                    label,
                    properties,
                    kind,
                    property_type,
                    enforced_label,
                } => {
                    self.note_schema_change();
                    self.apply_create_constraint(ConstraintDef {
                        name,
                        relationship,
                        label,
                        properties,
                        kind,
                        property_type,
                        enforced_label,
                    })?
                }
                RedoOp::DropConstraint { name } => {
                    self.note_schema_change();
                    self.drop_named_constraint(&name);
                }
                RedoOp::CatalogDerivedConstraint { constraint } => {
                    self.note_schema_change();
                    if let Some(enforced) = &constraint.enforced_label {
                        // An enforced label is always a node label (even on a
                        // relationship constraint, `sourceLabel`/`targetLabel`
                        // name the endpoint's label).
                        self.record_schema_names(false, std::iter::once(enforced.clone()));
                    }
                    if self
                        .catalog
                        .lock()
                        .unwrap()
                        .constraints
                        .get(&constraint.name)
                        .is_some_and(|def| matching_enforced_label(def, &constraint))
                    {
                        self.legacy_unenforced
                            .lock()
                            .unwrap()
                            .remove(&constraint.name);
                    }
                    self.theater
                        .lock()
                        .unwrap()
                        .derived_constraints
                        .insert(constraint.name.clone(), constraint);
                    self.invalidate_schema_snapshot();
                    // No install here: the load-bearing invariant is that
                    // no durable image carries a uniqueness kind in this
                    // record. Witness 1: its only production constructor
                    // (the CREATE CONSTRAINT push) is gated on
                    // `enforced_label`. Witness 2: the parser sets that
                    // field only on `nodeLabelExistence` /
                    // `sourceLabelExistence` / `targetLabelExistence`.
                    // Derived uniqueness reachable via `SetCurrentGraphType`
                    // is the theater half of `uniqueness_specs`;
                    // `rebuild_constraint_keys` covers it.
                }
                RedoOp::CatalogIndexDetail {
                    name,
                    detail,
                    options,
                } => {
                    // Decode before mutating: a corrupted op is an error,
                    // never a silently dropped index detail/options entry.
                    let options = redo::props_from_json(&options)?;
                    self.note_schema_change();
                    self.install_index_detail(name, detail, options);
                }
                RedoOp::PutDatabase {
                    name,
                    language,
                    composite,
                } => {
                    // ADR-0276: the databases catalog is store-level,
                    // shared by every namespace graph; per the ADR-0116 §8
                    // invariants only the fixed namespaces are kept,
                    // replayed entries for other names are ignored.
                    self.databases().put_database(&name, language, composite);
                }
                RedoOp::DropDatabase { .. } => {
                    // ADR-0116 §1/§8: the fixed namespaces cannot be
                    // dropped, and the `Namespace`-keyed catalog can only
                    // ever hold them, so a legacy `DROP DATABASE` redo is
                    // a no-op.
                }
                RedoOp::PutGraphType { name, body } => {
                    self.note_schema_change();
                    self.theater.lock().unwrap().graph_types.insert(name, body);
                    self.invalidate_schema_snapshot();
                }
                RedoOp::SetCurrentGraphType { body } => {
                    self.note_schema_change();
                    self.apply_current_graph_type(&body)?
                }
                RedoOp::PullIdentityPut {
                    source,
                    kind,
                    remote_id,
                    local_id,
                } => {
                    self.pull_identity_put(source, kind, remote_id, local_id);
                }
                RedoOp::OntologySet { .. } | RedoOp::OntologyDrop { .. } => {
                    // ADR-0120 §2/§3: store-level ops; they carry no graph
                    // mutation. The document lives with the store layer —
                    // no graph is derived from it (ADR-0229 §3) — so replay
                    // is a deliberate no-op here.
                }
            }
        }
        guard.commit();
        // Defer any pin-advance error until after both reclaim passes finish so
        // commit-time deletes and label suspects are still drained before
        // surfacing the failure (ADR-0595, ADR-0850).
        let pin_result = advance_pin.map_or(Ok(()), |pin| self.pin_slots.advance(pin, commit_ts));
        // ADR-0850: reclaim this commit's relationship deletes no pinned
        // snapshot can still see — after the window's end published the
        // commit ts, so the horizon reads it.
        self.reclaim_unpinned_rel_deletes(&deleted);
        // ADR-0595: reclaim the label postings the removal sites
        // suspected — here, the single-writer apply's tail, after every
        // op of this commit is installed, so no concurrent `index_add`
        // can race the removal. An empty candidate set is one horizon
        // read.
        self.drain_label_suspects();
        pin_result
    }
}
