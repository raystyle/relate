//! One node candidate's pipeline through the forward walk
//! ([`NodeGate::try_candidate`]): the far-node probe, the scan-predicate
//! gate and its admission pair, the bind, the inline `WHERE` and the
//! ready residual conjuncts at the walk's completion point, then the
//! finished row's offer or the next hop. Everything a candidate loop
//! derives once — the ready list, the gate, the `Completion`, the bind
//! rungs — is fixed in the gate before the loop runs.

use relate_core::{NodeId, Result};
use relate_ir::{Expr, NodePattern};

use crate::pattern_walk::{bind_path_length, bind_pattern_node, UsedRels};
use crate::row::Row;

use super::super::completion::{conjuncts_hold_at, Completion};
use super::super::named_path::bind_named_path;
use super::super::predicate_spec::{self, VarSpec};
use super::super::pushdown::ready_conjuncts_ordered;
use super::super::rider::BindingSink;
use super::{expand_rel, PathMatch};

/// The per-loop state of one node position's candidate loop.
pub(super) struct NodeGate<'g, 'a, 'data> {
    pm: &'g PathMatch<'a, 'data>,
    idx: usize,
    np: &'a NodePattern,
    /// The row every candidate binds onto.
    row: &'g Row,
    used: &'g UsedRels,
    path_len: u32,
    /// The residual's ready conjuncts, derived once for the whole loop
    /// (every candidate binds the same names before the residual runs),
    /// with the gate-settled conjuncts already skipped (predicate_spec.rs:
    /// the gate evaluated them under the candidate's own read).
    ready: Vec<&'a Expr>,
    /// The scan-predicate gate (predicate_spec.rs): what a gated
    /// candidate's one store read settles is `admit`'s policy.
    gate: Option<&'a VarSpec>,
    /// Whether this position completes the clause's match.
    completion: Completion,
}

impl<'g, 'a, 'data> NodeGate<'g, 'a, 'data> {
    pub(super) fn new(
        pm: &'g PathMatch<'a, 'data>,
        idx: usize,
        row: &'g Row,
        used: &'g UsedRels,
        path_len: u32,
    ) -> Self {
        let np = &pm.path.nodes[idx];
        Self {
            pm,
            idx,
            np,
            row,
            used,
            path_len,
            ready: ready_conjuncts_ordered(
                pm.residual,
                row,
                np.variable.as_ref(),
                pm.spec.settled_conjuncts(),
            ),
            gate: pm.spec.gate_spec(np, row),
            completion: pm.residual.completion_at(idx >= pm.path.rels.len()),
        }
    }

    /// One candidate through the clause's checks and onward: `true` once
    /// the sink is satisfied and the loop is over.
    pub(super) fn try_candidate(&self, id: NodeId, sink: &mut dyn BindingSink) -> Result<bool> {
        let PathMatch {
            graph,
            path,
            params,
            probe,
            ladder,
            ..
        } = *self.pm;
        let (np, idx, completion) = (self.np, self.idx, self.completion);
        graph.cancel_tick()?;
        if sink.halted() {
            return Ok(true);
        }
        if np
            .variable
            .as_ref()
            .is_some_and(|var| var.with_str(|text| probe.rejects(text, id)))
        {
            return Ok(false);
        }
        if !predicate_spec::candidate_ok(graph, self.gate, id, completion)? {
            return Ok(false);
        }
        // The admission's second half (predicate_spec.rs): a gated
        // candidate's one store read already covered `node_ok`'s
        // checks, so the pattern's own check runs only ungated.
        if !predicate_spec::admit(graph, self.gate, id, np, self.row, params)? {
            return Ok(false);
        }
        let mut row = self.row.clone();
        let named = path.binds_path_value();
        if !bind_pattern_node(graph, &mut row, np, id, idx, named, &ladder.node[idx]) {
            return Ok(false);
        }
        // Before the path's last node binds, the inline `WHERE` and a
        // raising conjunct defer to the completion pass (`Completion`,
        // `candidate_passes` re-reads both on the finished row): a
        // candidate the walk later abandons must not surface them.
        if !completion.verdict(crate::eval::where_clause_holds(
            graph,
            &row,
            np.where_clause.as_ref(),
            params,
        ))? {
            return Ok(false);
        }
        if !conjuncts_hold_at(graph, &row, &self.ready, params, completion)? {
            return Ok(false);
        }
        if idx >= path.rels.len() {
            if named {
                bind_named_path(graph, path, &mut row, &ladder.complete);
            } else if path.length_variable.is_some() {
                bind_path_length(&mut row, path, &ladder.complete, self.path_len);
            }
            sink.offer(graph, row, self.used)?;
        } else {
            let used = self.used.clone();
            crate::ctx::phase_walk(|| {
                expand_rel(self.pm, idx, id, row, used, self.path_len, sink)
            })?;
        }
        Ok(sink.halted())
    }
}
