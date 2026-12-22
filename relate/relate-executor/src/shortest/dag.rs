//! Shortest-path predecessor DAG (`Dag`), its completed-layer view (`Layer`),
//! trail-free multiplicity counting (`count_ways`), and lazy O(depth) trail
//! streaming (`for_each_trail_ordered`).

use std::collections::hash_map::Entry;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{NodeId, RelId, Result};

use crate::hash_seed::IdMap;
use crate::overlay::ExecGraph;
use crate::workspace::map_entries_bytes;

/// Summary of the shortest trails between two nodes without constructing any
/// trail: their common length (in relationships) and exact multiplicity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShortestCount {
    pub(crate) depth: u32,
    pub(crate) count: u128,
}

/// Outcome of a trail-free shortest-path count query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CountOutcome {
    /// No shortest path exists within the hop bounds.
    None,
    /// Shortest path(s) exist at `depth` with exact multiplicity `count`.
    Some(ShortestCount),
    /// The exact multiplicity exceeded `u128::MAX` (caller declines).
    Overflow,
}

/// Orientation in which a predecessor DAG streams its trails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrailOrder {
    /// Emit edges from the search origin to the target (`origin -> target`).
    OriginFirst,
    /// Emit edges directly in predecessor-walk order (`target -> origin`)
    /// without reversing.
    TargetFirst,
}

enum DagMode {
    Single,
    All {
        more: IdMap<NodeId, Vec<(NodeId, RelId)>>,
    },
}

/// A layered search's result: the shortest-path predecessors of every node
/// it reached.
pub(crate) struct Dag {
    origin: NodeId,
    mode: DagMode,
    /// Depth and first predecessor of each reached node other than the
    /// origin. The origin is never a member: a hop back to it is ignored
    /// at admission, so every entry carries a real first predecessor.
    first: IdMap<NodeId, (u32, (NodeId, RelId))>,
}

/// One completed layer of a layered search, handed to the `on_layer`
/// consumer of [`super::Search::dag_layers`]: the nodes just reached, in
/// discovery order, over the search's settled predecessors. Its
/// [`Layer::for_each_trail`] reads only the reported nodes — a node's
/// predecessors are final once its layer completes, so a caller can read
/// and emit the layer's trails at once, before the deeper layers expand.
pub(crate) struct Layer<'a> {
    dag: &'a Dag,
    nodes: &'a [NodeId],
}

impl Layer<'_> {
    /// This layer's nodes, in discovery order.
    pub(crate) fn nodes(&self) -> &[NodeId] {
        self.nodes
    }

    /// Stream every trail the search holds from its origin to `target`,
    /// stopping immediately when `on_trail` returns `Ok(true)`. `target`
    /// must be one of this layer's nodes, whose predecessors are settled.
    pub(crate) fn for_each_trail(
        &self,
        graph: &ExecGraph<'_>,
        target: NodeId,
        order: TrailOrder,
        on_trail: impl FnMut(&[RelId]) -> Result<bool>,
    ) -> Result<bool> {
        debug_assert!(
            self.nodes.contains(&target),
            "Layer::for_each_trail: {target} is not a node of this layer"
        );
        self.dag
            .for_each_trail_ordered(graph, target, order, on_trail)
    }

    /// Shortest depth and multiplicity from the search's origin to `target`
    /// without constructing any trail.
    pub(crate) fn count_and_depth(
        &self,
        graph: &ExecGraph<'_>,
        target: NodeId,
        memo: &mut IdMap<NodeId, u128>,
        charge: &mut WorkspaceCharge,
    ) -> Result<CountOutcome> {
        debug_assert!(
            self.nodes.contains(&target),
            "Layer::count_and_depth: {target} is not a node of this layer"
        );
        self.dag.count_outcome(graph, target, memo, charge)
    }
}

impl Dag {
    /// Empty predecessor DAG rooted at `origin`; retains every same-depth
    /// shortest predecessor when `all` is set, or only the first otherwise.
    pub(super) fn new(origin: NodeId, all: bool) -> Self {
        let mode = if all {
            DagMode::All {
                more: IdMap::default(),
            }
        } else {
            DagMode::Single
        };
        Self {
            origin,
            mode,
            first: IdMap::default(),
        }
    }

    fn extras(&self, node: NodeId) -> &[(NodeId, RelId)] {
        match &self.mode {
            DagMode::Single => &[],
            DagMode::All { more } => more.get(&node).map(Vec::as_slice).unwrap_or(&[]),
        }
    }

    fn predecessors(&self, node: NodeId) -> impl Iterator<Item = (NodeId, RelId)> + '_ {
        let first = self
            .first
            .get(&node)
            .expect("non-origin node in DAG has a first predecessor")
            .1;
        std::iter::once(first).chain(self.extras(node).iter().copied())
    }

    fn ways(&self, pred: NodeId, memo: &IdMap<NodeId, u128>) -> u128 {
        if pred == self.origin {
            1
        } else {
            *memo
                .get(&pred)
                .expect("post-order DFS computed predecessor before node")
        }
    }

    fn count_outcome(
        &self,
        graph: &ExecGraph<'_>,
        target: NodeId,
        memo: &mut IdMap<NodeId, u128>,
        charge: &mut WorkspaceCharge,
    ) -> Result<CountOutcome> {
        let Some(depth) = self.depth(target) else {
            return Ok(CountOutcome::None);
        };
        match &self.mode {
            DagMode::Single => Ok(CountOutcome::Some(ShortestCount { depth, count: 1 })),
            DagMode::All { .. } => match self.count_ways(graph, target, memo, charge)? {
                Some(0) => Ok(CountOutcome::None),
                Some(count) => Ok(CountOutcome::Some(ShortestCount { depth, count })),
                None => Ok(CountOutcome::Overflow),
            },
        }
    }

    /// The root node this predecessor DAG was grown from.
    pub(super) fn origin(&self) -> NodeId {
        self.origin
    }

    /// Borrow a completed-layer view over `nodes` settled in this DAG.
    pub(super) fn layer<'a>(&'a self, nodes: &'a [NodeId]) -> Layer<'a> {
        Layer { dag: self, nodes }
    }

    /// Record an arrival at `to` via `(from, rid)` at `depth`. Ignores
    /// arrivals back at `self.origin`; on a first visit invokes `admit_new`
    /// before inserting and returns `Ok(true)` when newly discovered; on a
    /// same-depth revisit under [`PathMode::All`] records an extra predecessor
    /// and returns `Ok(false)`.
    pub(super) fn record_arrival(
        &mut self,
        from: NodeId,
        to: NodeId,
        rid: RelId,
        depth: u32,
        admit_new: impl FnOnce() -> Result<bool>,
    ) -> Result<bool> {
        if to == self.origin {
            return Ok(false);
        }
        match self.first.entry(to) {
            Entry::Vacant(v) => {
                if !admit_new()? {
                    return Ok(false);
                }
                v.insert((depth, (from, rid)));
                Ok(true)
            }
            Entry::Occupied(o) => {
                if o.get().0 == depth {
                    if let DagMode::All { more } = &mut self.mode {
                        more.entry(to).or_default().push((from, rid));
                    }
                }
                Ok(false)
            }
        }
    }

    /// Whether the search reached `node`: its origin or a node it keeps
    /// predecessors for.
    pub(super) fn holds(&self, node: NodeId) -> bool {
        node == self.origin || self.first.contains_key(&node)
    }

    /// Shortest depth from `self.origin` to `node`, or `None` if unreached.
    pub(crate) fn depth(&self, node: NodeId) -> Option<u32> {
        if node == self.origin {
            Some(0)
        } else {
            self.first.get(&node).map(|&(d, _)| d)
        }
    }

    /// Count shortest trails from `self.origin` to `target` over the
    /// predecessor DAG without reconstructing any trail:
    /// `ways[origin] = 1`, `ways[v] = sum_{(u, _rid) in preds(v)} ways[u]`.
    ///
    /// Uses an explicit post-order stack (flat native stack) and memoizes
    /// per-node counts in `memo` (charged to `charge`), running in
    /// `O(|V_dag| + |E_dag|)` amortized across targets in the same DAG.
    /// Parallel edges between the same `(u, v)` pair occupy separate entries
    /// in `first`/`more` and each contributes `ways[u]`. Returns `Ok(None)`
    /// on `u128` overflow.
    pub(crate) fn count_ways(
        &self,
        graph: &ExecGraph<'_>,
        target: NodeId,
        memo: &mut IdMap<NodeId, u128>,
        charge: &mut WorkspaceCharge,
    ) -> Result<Option<u128>> {
        if target == self.origin {
            return Ok(Some(1));
        }
        if !self.first.contains_key(&target) {
            return Ok(Some(0));
        }
        if let Some(&ways) = memo.get(&target) {
            return Ok(Some(ways));
        }
        enum DfsFrame {
            Expand(NodeId),
            Reduce(NodeId),
        }
        let mut stack = vec![DfsFrame::Expand(target)];
        while let Some(frame) = stack.pop() {
            graph.cancel_tick()?;
            match frame {
                DfsFrame::Expand(node) => {
                    if node == self.origin || memo.contains_key(&node) {
                        continue;
                    }
                    stack.push(DfsFrame::Reduce(node));
                    for (pred, _) in self.predecessors(node) {
                        if pred != self.origin && !memo.contains_key(&pred) {
                            stack.push(DfsFrame::Expand(pred));
                        }
                    }
                }
                DfsFrame::Reduce(node) => {
                    if node == self.origin || memo.contains_key(&node) {
                        continue;
                    }
                    let mut sum: u128 = 0;
                    for (pred, _) in self.predecessors(node) {
                        match sum.checked_add(self.ways(pred, memo)) {
                            Some(next) => sum = next,
                            None => return Ok(None),
                        }
                    }
                    memo.insert(node, sum);
                    if memo.len().is_power_of_two() {
                        charge.resize_with(|| map_entries_bytes(memo.len()))?;
                    }
                }
            }
        }
        charge.resize_with(|| map_entries_bytes(memo.len()))?;
        Ok(Some(
            *memo
                .get(&target)
                .expect("target was reached and computed above"),
        ))
    }

    /// Stream every trail the search holds from its origin to `target`,
    /// calling `on_trail` with a reusable slice in `order` and halting
    /// immediately when `on_trail` returns `Ok(true)`.
    ///
    /// Uses O(depth) scratch memory (an explicit DFS cursor stack plus one
    /// reusable trail buffer) and never materializes all trails at once
    /// (ADR-0555).
    pub(crate) fn for_each_trail_ordered(
        &self,
        graph: &ExecGraph<'_>,
        target: NodeId,
        order: TrailOrder,
        mut on_trail: impl FnMut(&[RelId]) -> Result<bool>,
    ) -> Result<bool> {
        if !self.holds(target) {
            return Ok(false);
        }
        let Some(&(_, first_edge)) = self.first.get(&target) else {
            return on_trail(&[]);
        };
        enum FrameCursor<'a> {
            First((NodeId, RelId), &'a [(NodeId, RelId)]),
            More(&'a [(NodeId, RelId)]),
        }
        impl FrameCursor<'_> {
            fn next(&mut self) -> Option<(NodeId, RelId)> {
                match self {
                    Self::First(edge, rest) => {
                        let out = *edge;
                        *self = Self::More(rest);
                        Some(out)
                    }
                    Self::More([head, tail @ ..]) => {
                        let out = *head;
                        *self = Self::More(tail);
                        Some(out)
                    }
                    Self::More([]) => None,
                }
            }
        }
        let frame_for =
            |node: NodeId, first: (NodeId, RelId)| FrameCursor::First(first, self.extras(node));
        let mut stack = vec![frame_for(target, first_edge)];
        let mut rev_buf: Vec<RelId> = Vec::new();
        let mut fwd_buf: Vec<RelId> = Vec::new();

        while let Some(frame) = stack.last_mut() {
            let Some((prev, rid)) = frame.next() else {
                stack.pop();
                rev_buf.pop();
                continue;
            };
            graph.cancel_tick()?;
            rev_buf.push(rid);
            if let Some(&(_, prev_first)) = self.first.get(&prev) {
                stack.push(frame_for(prev, prev_first));
            } else {
                let halted = match order {
                    TrailOrder::OriginFirst => {
                        fwd_buf.clear();
                        fwd_buf.extend(rev_buf.iter().rev().copied());
                        on_trail(&fwd_buf)?
                    }
                    TrailOrder::TargetFirst => on_trail(&rev_buf)?,
                };
                rev_buf.pop();
                if halted {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Every trail the search holds from its origin to `target`, origin
    /// first: all predecessor chains of an all-path search, the first chain
    /// otherwise. Empty when `target` was not reached.
    pub(crate) fn trails(&self, graph: &ExecGraph<'_>, target: NodeId) -> Result<Vec<Vec<RelId>>> {
        let mut out = Vec::new();
        self.for_each_trail_ordered(graph, target, TrailOrder::OriginFirst, |trail| {
            out.push(trail.to_vec());
            Ok(false)
        })?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;

    fn build_diamond(all: bool) -> Dag {
        let mut dag = Dag::new(0, all);
        assert!(dag.record_arrival(0, 1, 10, 1, || Ok(true)).unwrap());
        assert!(dag.record_arrival(0, 2, 11, 1, || Ok(true)).unwrap());
        assert!(dag.record_arrival(1, 3, 12, 2, || Ok(true)).unwrap());
        assert!(!dag.record_arrival(2, 3, 13, 2, || Ok(true)).unwrap());
        dag
    }

    #[test]
    fn single_mode_keeps_only_the_first_arrival() {
        let g = Graph::default();
        let view = ExecGraph::read(&g);
        let single = build_diamond(false);
        assert!(single.extras(3).is_empty());

        let mut memo = IdMap::default();
        let mut charge = WorkspaceCharge::empty();
        assert_eq!(
            single
                .layer(&[3])
                .count_and_depth(&view, 3, &mut memo, &mut charge)
                .unwrap(),
            CountOutcome::Some(ShortestCount { depth: 2, count: 1 })
        );
    }

    #[test]
    fn all_mode_counts_the_diamond_and_streams_both_trails() {
        let g = Graph::default();
        let view = ExecGraph::read(&g);
        let all = build_diamond(true);
        assert_eq!(all.extras(3), &[(2, 13)]);

        let mut memo = IdMap::default();
        let mut charge = WorkspaceCharge::empty();
        assert_eq!(
            all.layer(&[3])
                .count_and_depth(&view, 3, &mut memo, &mut charge)
                .unwrap(),
            CountOutcome::Some(ShortestCount { depth: 2, count: 2 })
        );
        assert_eq!(
            all.trails(&view, 3).unwrap(),
            vec![vec![10, 12], vec![11, 13]]
        );
    }
}
