//! One run's guard bundle: the [`RunGuards`] the frontier runner's check
//! points read — the NFA's own guard tables over the run's evaluation
//! context, answering through the per-state verdict memos
//! ([`StateMemos`](super::guard_memo::StateMemos)) the frontier BFS and
//! the re-arrival search co-own.

use relate_core::{NodeId, Result, Value};

use super::frontier_tables::Parents;
use super::guard_memo::StateMemos;
use super::nfa::{FrontierNfa, STATE_CEILING};
use crate::ctx::ExecCtx;
use crate::eval::{eval, predicate_value_holds};
use crate::row::Row;

/// One run's guard facts: the NFA's own guard tables (the forced rung's
/// compile, [`super::nfa`]) read against the run's evaluation context —
/// the one bundle the BFS's check points share. The per-state guards
/// are the walker's own `node_ok` over each state's interior node
/// patterns; the per-transition predicates are the group WHEREs, each
/// referenced variable resolved to its last binding on the walk.
pub(crate) struct RunGuards<'c, 'n> {
    pub(crate) ctx: ExecCtx<'c>,
    pub(crate) nfa: &'n FrontierNfa,
    /// The per-state verdict memos (LABS-1478): a guard reads only the
    /// node, the stage's parameters and the run's fixed view.
    pub(crate) memos: StateMemos,
}

impl RunGuards<'_, '_> {
    /// Whether `node` satisfies every guard the state carries: `Ok(true)`
    /// on an unguarded state without a read, and a failing guard is a
    /// plain `false` — the pair-level answer the DFS's own per-node check
    /// would give for the same position.
    pub(crate) fn state_admits(&self, state: u32, node: NodeId) -> Result<bool> {
        self.memos
            .state_admits(self.ctx.graph, self.nfa, self.ctx.params, state, node)
    }

    /// The transition's group predicate at one arrival: each referenced
    /// variable reads its LAST binding — the arrival node at the
    /// transition's landing state, the departure node at its source
    /// state, the first-arrival chain's most recent cell at any earlier
    /// state — and the predicate evaluates over that binding row with
    /// the engine's own evaluator, the DFS's per-round semantics spelled
    /// at the pair level. An unguarded transition is a plain `true`.
    pub(crate) fn predicate_admits(
        &self,
        transition: usize,
        from: (NodeId, u32),
        arrival: NodeId,
        to: u32,
        parents: &Parents<'_>,
    ) -> Result<bool> {
        let Some(predicate) = &self.nfa.predicates[transition] else {
            return Ok(true);
        };
        let mut row = Row::new();
        for (name, state) in &predicate.vars {
            let node = if *state == to {
                arrival
            } else if *state == from.1 {
                from.0
            } else {
                last_bound(parents, from, *state)
            };
            let node = self
                .ctx
                .graph
                .node(node)
                .expect("a walked node is live under the view that walked it");
            row.insert(name.clone(), Value::from_node(node));
        }
        // The pattern engines' per-trial WHERE reads the one predicate
        // policy (ADR-0458 §7): a runtime list/path converts (live: a QPP
        // leg `WHERE r.ls` accepts a non-empty list), a non-boolean is the
        // typed rejection live raises (22N01).
        predicate_value_holds(&eval(
            self.ctx.graph,
            &row,
            &predicate.expr,
            self.ctx.params,
        )?)
    }
}

/// The variable's last binding on the first-arrival chain: walk back
/// from `from` to the most recent cell at `state`. The compile proved
/// every referenced position lies between the round's start and the
/// guard's departure state, so the walk finds the binding within the
/// round, never past its boundary — the expects below are that proof's
/// invariant, not a handled failure (there is no form of it: the
/// predicate would not have compiled).
fn last_bound(parents: &Parents<'_>, from: (NodeId, u32), state: u32) -> NodeId {
    let (mut node, mut at) = from;
    for _ in 0..STATE_CEILING {
        let parent = parents
            .parent_of(node, at)
            .expect("the compile proved the referenced position lies on the chain");
        if parent.state == state {
            return parent.node;
        }
        node = parent.node;
        at = parent.state;
    }
    unreachable!("the first-arrival chain is shorter than the state ceiling")
}
