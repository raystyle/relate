//! Morsel-batch cross-slot predicate evaluation (`a <> b`, `a = b`,
//! `[NOT] (a)-[:T]-(b)`, `[NOT] EXISTS { (a)-[:T]-(b) }`) inside
//! `MorselPipeline` — the evaluation half: the stage partition
//! ([`StageCrossFilters`]) and the CSR `EdgeExists`/`HopExists`
//! probes, with integer node comparisons sorted ahead of adjacency
//! lookups so cheap comparisons clear [`SelectionMask`] bits first.
//! The raw→prepared compilation lives in the sibling
//! `cross_filter_prepared.rs`.

use relate_core::{NodeId, Result};
use relate_ir::Direction;

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{SelectionMask, BATCH_ROWS};
use crate::exec::join::csr_intersect::{peer_run, CsrCache};
use crate::exec::kernels::matcher::CrossSlotFilter;
use crate::exec::kernels::program::InternedLabels;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::morsel_pipeline::MorselChunk;
use crate::graph::MorselReadGuards;
use crate::overlay::ExecGraph;
use crate::store::RelTypes;
use crate::UsedSet;

use super::cross_filter_prepared::PreparedCrossFilter;

/// Cross-slot filters partitioned by pipeline stage, plus a [`CsrCache`]
/// for `EdgeExists`/`HopExists` probes (empty when unused).
pub(crate) struct StageCrossFilters<'a> {
    start: Vec<PreparedCrossFilter<'a>>,
    hops: Vec<Vec<PreparedCrossFilter<'a>>>,
    csr_cache: CsrCache,
    seen_scratch: UsedSet,
    peer_buf: Vec<NodeId>,
}

impl<'a> StageCrossFilters<'a> {
    /// Prepare all `filters` for a `k`-hop pipeline window whose node slots are
    /// shifted down by `slot_offset` relative to the original chain.
    pub(crate) fn prepare(
        ctx: ExecCtx<'_>,
        filters: &'a [CrossSlotFilter<'a>],
        k: usize,
        slot_offset: usize,
    ) -> Result<Self> {
        let mut start = Vec::new();
        let mut hops: Vec<Vec<PreparedCrossFilter<'a>>> = (0..k).map(|_| Vec::new()).collect();
        let mut unique_types: Vec<RelTypes> = Vec::new();

        let shift = |slot: usize| {
            slot.checked_sub(slot_offset).ok_or_else(|| {
                relate_core::Error::semantic("cross-slot filter slot precedes pipeline window")
            })
        };
        for raw in filters {
            let prepared = PreparedCrossFilter::prepare(raw, ctx, &shift, &mut unique_types)?;
            // The raw filter owns the stage classification (`max_slot`
            // beside `slots()` at the matcher) and `shift` is monotone,
            // so the shifted max is the max of the shifted slots — one
            // shifted value, never a re-derived pair.
            let max_slot = shift(raw.max_slot())?;
            debug_assert!(
                max_slot <= k,
                "cross-slot filter max_slot {max_slot} exceeds pipeline hop count {k}"
            );
            if max_slot == 0 {
                start.push(prepared);
            } else {
                hops[max_slot - 1].push(prepared);
            }
        }

        // Run cheap pure-id SlotPreds, then property SlotPreds, before CSR EdgeExists/HopExists probes.
        start.sort_by_key(PreparedCrossFilter::eval_priority);
        for stage in &mut hops {
            stage.sort_by_key(PreparedCrossFilter::eval_priority);
        }

        Ok(Self {
            start,
            hops,
            csr_cache: CsrCache::new(ctx.graph)?,
            seen_scratch: UsedSet::default(),
            peer_buf: Vec::new(),
        })
    }

    #[inline]
    pub(crate) fn has_start_filters(&self) -> bool {
        !self.start.is_empty()
    }

    /// Evaluate start-stage (`max_slot == 0`) cross-slot filters on `chunk`.
    pub(crate) fn eval_start(
        &mut self,
        ctx: ExecCtx<'_>,
        chunk: &MorselChunk,
        mask: &mut SelectionMask,
    ) -> Result<()> {
        eval_filters(
            ctx,
            &mut self.start,
            &mut self.csr_cache,
            &mut self.seen_scratch,
            &mut self.peer_buf,
            chunk,
            mask,
        )
    }

    /// Evaluate hop `j` (`max_slot == j + 1`) cross-slot filters on `chunk`.
    pub(crate) fn eval_hop(
        &mut self,
        ctx: ExecCtx<'_>,
        j: usize,
        chunk: &MorselChunk,
        mask: &mut SelectionMask,
    ) -> Result<()> {
        eval_filters(
            ctx,
            &mut self.hops[j],
            &mut self.csr_cache,
            &mut self.seen_scratch,
            &mut self.peer_buf,
            chunk,
            mask,
        )
    }
}

/// Pure anchor-side selection from precomputed endpoint degrees `(deg_a, deg_b)`.
#[inline]
fn pick_smaller_side(
    deg_a: usize,
    deg_b: usize,
    a: NodeId,
    dir: Direction,
    b: NodeId,
) -> (NodeId, Direction, NodeId, usize, bool) {
    if deg_b < deg_a {
        (b, dir.flip(), a, deg_b, true)
    } else {
        (a, dir, b, deg_a, false)
    }
}

/// Read path for `EdgeExists` probes: either per-morsel read guards (clean
/// read-only snapshot) or the overlay-aware `ExecGraph` fallback.
enum EdgeProbeAccess<'a> {
    Guarded(&'a MorselReadGuards<'a>, u64),
    Overlay,
}

impl EdgeProbeAccess<'_> {
    #[inline]
    fn admits_node(
        &self,
        graph: &ExecGraph<'_>,
        labels: &InternedLabels<'_>,
        node: NodeId,
    ) -> bool {
        match self {
            Self::Guarded(g, ts) => labels.admits_with_guard(&g.nodes, *ts, node),
            Self::Overlay => labels.admits(graph, node),
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn load_slice(
        &self,
        graph: &ExecGraph<'_>,
        csr_cache: &mut CsrCache,
        seen_scratch: &mut UsedSet,
        anchor: NodeId,
        scan_dir: Direction,
        type_slot: u16,
        types: &RelTypes,
    ) -> Result<crate::exec::join::csr_intersect::LoadedSlice> {
        match self {
            Self::Guarded(g, _) => csr_cache.load_with_guards(
                graph,
                &g.adj,
                &g.rels,
                anchor,
                scan_dir,
                type_slot,
                types,
                seen_scratch,
            ),
            Self::Overlay => csr_cache.load(graph, anchor, scan_dir, type_slot, types),
        }
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn edge_exists(
        &self,
        graph: &ExecGraph<'_>,
        csr_cache: &mut CsrCache,
        seen_scratch: &mut UsedSet,
        a: NodeId,
        b: NodeId,
        dir: Direction,
        type_slot: u16,
        types: &RelTypes,
        labels_a: &InternedLabels<'_>,
        labels_b: &InternedLabels<'_>,
    ) -> Result<bool> {
        if !self.admits_node(graph, labels_a, a) || !self.admits_node(graph, labels_b, b) {
            return Ok(false);
        }
        // Probe an already-cached sorted CSR slice in O(log deg) before
        // paying to load and sort an uncached neighbor list on the other side.
        if let Some(slice) = csr_cache.get_cached(a, dir, type_slot) {
            return Ok(!peer_run(slice.as_slice(), b).is_empty());
        }
        if let Some(slice) = csr_cache.get_cached(b, dir.flip(), type_slot) {
            return Ok(!peer_run(slice.as_slice(), a).is_empty());
        }
        match self {
            Self::Guarded(g, _) => {
                let deg_a = g.adj.typed_adj_len(a, dir, types);
                let deg_b = g.adj.typed_adj_len(b, dir.flip(), types);
                let (anchor, scan_dir, target, min_deg, _) =
                    pick_smaller_side(deg_a, deg_b, a, dir, b);
                if min_deg == 0 {
                    return Ok(false);
                }
                let slice = self.load_slice(
                    graph,
                    csr_cache,
                    seen_scratch,
                    anchor,
                    scan_dir,
                    type_slot,
                    types,
                )?;
                Ok(!peer_run(slice.as_slice(), target).is_empty())
            }
            Self::Overlay => {
                let deg_a = graph.typed_adj_len_resolved(a, dir, types);
                let deg_b = graph.typed_adj_len_resolved(b, dir.flip(), types);
                let (anchor, scan_dir, target, _, _) = pick_smaller_side(deg_a, deg_b, a, dir, b);
                let slice = self.load_slice(
                    graph,
                    csr_cache,
                    seen_scratch,
                    anchor,
                    scan_dir,
                    type_slot,
                    types,
                )?;
                Ok(!peer_run(slice.as_slice(), target).is_empty())
            }
        }
    }
}

/// If at least 4 active rows in `mask` all share a single constant `NodeId`
/// in `col`, return that constant node so its sorted CSR slice can be loaded
/// once and binary-searched across the whole chunk (REL8-317).
fn constant_active_node(col: &[NodeId], mask: &SelectionMask) -> Option<NodeId> {
    let mut first: Option<NodeId> = None;
    let mut count = 0usize;
    for i in mask.iter_set(col.len()) {
        let id = col[i];
        match first {
            None => first = Some(id),
            Some(prev) if prev != id => return None,
            Some(_) => {}
        }
        count += 1;
    }
    (count >= 4).then_some(first).flatten()
}

#[allow(clippy::too_many_arguments)]
fn eval_constant_anchor_exists(
    graph: &ExecGraph<'_>,
    access: &EdgeProbeAccess<'_>,
    csr_cache: &mut CsrCache,
    seen_scratch: &mut UsedSet,
    anchor: NodeId,
    targets: &[NodeId],
    scan_dir: Direction,
    type_slot: u16,
    types: &RelTypes,
    anchor_labels: &InternedLabels<'_>,
    target_labels: &InternedLabels<'_>,
    negated: bool,
    mask: &mut SelectionMask,
) -> Result<()> {
    if !access.admits_node(graph, anchor_labels, anchor) {
        if !negated {
            *mask = SelectionMask::all_set(0);
        }
        return Ok(());
    }
    let slice = access.load_slice(
        graph,
        csr_cache,
        seen_scratch,
        anchor,
        scan_dir,
        type_slot,
        types,
    )?;
    if slice.is_empty() {
        if !negated {
            *mask = SelectionMask::all_set(0);
        }
        return Ok(());
    }
    let hops = slice.as_slice();
    for (i, &target) in targets.iter().enumerate() {
        if !mask.is_set(i) {
            continue;
        }
        graph.cancel_tick()?;
        let found =
            access.admits_node(graph, target_labels, target) && !peer_run(hops, target).is_empty();
        if found == negated {
            mask.clear(i);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn eval_edge_exists(
    graph: &ExecGraph<'_>,
    access: &EdgeProbeAccess<'_>,
    csr_cache: &mut CsrCache,
    seen_scratch: &mut UsedSet,
    col_a: &[NodeId],
    col_b: &[NodeId],
    dir: Direction,
    type_slot: u16,
    types: &RelTypes,
    labels_a: &InternedLabels<'_>,
    labels_b: &InternedLabels<'_>,
    negated: bool,
    mask: &mut SelectionMask,
) -> Result<()> {
    if let Some(a0) = constant_active_node(col_a, mask) {
        return eval_constant_anchor_exists(
            graph,
            access,
            csr_cache,
            seen_scratch,
            a0,
            col_b,
            dir,
            type_slot,
            types,
            labels_a,
            labels_b,
            negated,
            mask,
        );
    }
    if let Some(b0) = constant_active_node(col_b, mask) {
        return eval_constant_anchor_exists(
            graph,
            access,
            csr_cache,
            seen_scratch,
            b0,
            col_a,
            dir.flip(),
            type_slot,
            types,
            labels_b,
            labels_a,
            negated,
            mask,
        );
    }
    for i in 0..col_a.len() {
        if !mask.is_set(i) {
            continue;
        }
        graph.cancel_tick()?;
        let found = access.edge_exists(
            graph,
            csr_cache,
            seen_scratch,
            col_a[i],
            col_b[i],
            dir,
            type_slot,
            types,
            labels_a,
            labels_b,
        )?;
        if found == negated {
            mask.clear(i);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn eval_hop_exists(
    ctx: ExecCtx<'_>,
    csr_cache: &mut CsrCache,
    peer_buf: &mut Vec<NodeId>,
    col_a: &[NodeId],
    dir: Direction,
    type_slot: u16,
    types: &RelTypes,
    labels_a: &InternedLabels<'_>,
    target_filter: &mut PreparedNodeFilter<'_>,
    negated: bool,
    mask: &mut SelectionMask,
) -> Result<()> {
    let graph = ctx.graph;
    let unfiltered_target = target_filter.is_unfiltered();
    for (i, &a) in col_a.iter().enumerate() {
        if !mask.is_set(i) {
            continue;
        }
        graph.cancel_tick()?;
        let found = if !labels_a.admits(graph, a) {
            false
        } else {
            let slice = csr_cache.load(graph, a, dir, type_slot, types)?;
            let pairs = slice.as_slice();
            if unfiltered_target {
                !pairs.is_empty()
            } else {
                let mut hit = false;
                peer_buf.clear();
                let mut prev: Option<NodeId> = None;
                for hop in pairs {
                    let peer = hop.peer;
                    if prev == Some(peer) {
                        continue;
                    }
                    prev = Some(peer);
                    peer_buf.push(peer);
                    if peer_buf.len() >= BATCH_ROWS {
                        let mut sub_mask = SelectionMask::all_set(peer_buf.len());
                        target_filter.filter_batch(ctx, peer_buf, &mut sub_mask)?;
                        if sub_mask.count_ones(peer_buf.len()) > 0 {
                            hit = true;
                            break;
                        }
                        peer_buf.clear();
                    }
                }
                if !hit && !peer_buf.is_empty() {
                    let mut sub_mask = SelectionMask::all_set(peer_buf.len());
                    target_filter.filter_batch(ctx, peer_buf, &mut sub_mask)?;
                    hit = sub_mask.count_ones(peer_buf.len()) > 0;
                }
                hit
            }
        };
        if found == negated {
            mask.clear(i);
        }
    }
    Ok(())
}

fn eval_filters(
    ctx: ExecCtx<'_>,
    filters: &mut [PreparedCrossFilter<'_>],
    csr_cache: &mut CsrCache,
    seen_scratch: &mut UsedSet,
    peer_buf: &mut Vec<NodeId>,
    chunk: &MorselChunk,
    mask: &mut SelectionMask,
) -> Result<()> {
    if filters.is_empty() {
        return Ok(());
    }
    let count = chunk.len();
    let graph = ctx.graph;
    let batched_read = graph.has_no_pending_writes();
    // Acquire read guards lazily once per `eval_filters` call in canonical lock
    // order (`out_delta -> out_sealed -> in_delta -> in_sealed -> rels -> nodes`)
    // only if an `EdgeExists` filter actually has surviving rows; dropped before
    // returning or running `HopExists` (whose `NodeBytecode` acquires its own guards).
    let mut guards: Option<MorselReadGuards<'_>> = None;

    for filter in filters {
        if mask.count_ones(count) == 0 {
            break;
        }
        match filter {
            PreparedCrossFilter::SlotPred(pred) => {
                let col_a = &chunk.nodes[pred.slot_a];
                let col_b = &chunk.nodes[pred.slot_b];
                if pred.is_id_only() {
                    for i in 0..count {
                        if mask.is_set(i) && !pred.op.matches_id(col_a[i], col_b[i]) {
                            mask.clear(i);
                        }
                    }
                } else if batched_read
                    && pred.prop_guard_ready()
                    && graph.base().serving_store(graph.snapshot_ts()).is_none()
                {
                    let g = guards.get_or_insert_with(|| graph.base().morsel_read_guards());
                    let ts = graph.snapshot_ts();
                    let cancel = graph.cancel_token();
                    for i in 0..count {
                        if mask.is_set(i)
                            && !pred.admits_guarded(cancel, &g.nodes, ts, col_a[i], col_b[i])?
                        {
                            mask.clear(i);
                        }
                    }
                } else {
                    guards = None;
                    for i in 0..count {
                        if mask.is_set(i) && !pred.admits_owned(graph, col_a[i], col_b[i])? {
                            mask.clear(i);
                        }
                    }
                }
            }
            PreparedCrossFilter::EdgeExists {
                slot_a,
                slot_b,
                dir,
                type_slot,
                types,
                labels_a,
                labels_b,
                negated,
            } => {
                let access = if batched_read {
                    let g = guards.get_or_insert_with(|| graph.base().morsel_read_guards());
                    EdgeProbeAccess::Guarded(g, graph.snapshot_ts())
                } else {
                    EdgeProbeAccess::Overlay
                };
                eval_edge_exists(
                    graph,
                    &access,
                    csr_cache,
                    seen_scratch,
                    &chunk.nodes[*slot_a][..count],
                    &chunk.nodes[*slot_b][..count],
                    *dir,
                    *type_slot,
                    types,
                    labels_a,
                    labels_b,
                    *negated,
                    mask,
                )?;
            }
            PreparedCrossFilter::HopExists {
                slot_a,
                dir,
                type_slot,
                types,
                labels_a,
                target_filter,
                negated,
            } => {
                guards = None;
                eval_hop_exists(
                    ctx,
                    csr_cache,
                    peer_buf,
                    &chunk.nodes[*slot_a][..count],
                    *dir,
                    *type_slot,
                    types,
                    labels_a,
                    target_filter,
                    *negated,
                    mask,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use relate_core::Value;

    use crate::exec::test_support::{
        exec_cypher, profiled, same_rows, try_exec_cypher_params, walk_only, Builder,
    };
    use crate::metrics::KernelRung;

    fn build_pokec_q40_graph() -> crate::graph::Graph {
        let b = Builder::new();
        let u = b.prop_node(
            "u",
            &["User"],
            &[("ID", Value::Int(5867)), ("age", Value::Int(30))],
        );
        let mut friends = Vec::new();
        for i in 0..20 {
            let f = b.prop_node(
                &format!("f{i}"),
                &["User"],
                &[("ID", Value::Int(100 + i)), ("age", Value::Int(20 + i % 5))],
            );
            b.rel(u, f, "KNOWS", &[]);
            friends.push(f);
        }
        // Create targets with varying labels, age, gender, plus parallel edges.
        let mut targets = Vec::new();
        for j in 0..16 {
            let labels: &[&str] = if j % 4 == 0 { &["Bot"] } else { &["User"] };
            let age = if j % 3 == 0 { 25 } else { 31 };
            let gender = if j % 2 == 0 { 0 } else { 1 };
            let g = b.prop_node(
                &format!("g{j}"),
                labels,
                &[
                    ("ID", Value::Int(1000 + j)),
                    ("age", Value::Int(age)),
                    ("gender", Value::Int(gender)),
                ],
            );
            targets.push(g);
        }
        for (i, &f) in friends.iter().enumerate() {
            if i % 5 == 0 {
                // No outgoing KNOWS edges at all.
                continue;
            }
            let t1 = targets[i % targets.len()];
            let t2 = targets[(i * 3 + 1) % targets.len()];
            b.rel(f, t1, "KNOWS", &[]);
            b.rel(f, t1, "KNOWS", &[]); // parallel edge to same neighbor
            b.rel(f, t2, "KNOWS", &[]);
            b.rel(t2, f, "KNOWS", &[]); // incoming edge for reverse-dir tests
        }
        b.done()
    }

    #[test]
    fn hop_exists_pokec_q40_and_perturbations_match_walker_and_engage_chain() {
        let g = build_pokec_q40_graph();
        let g_walk = walk_only(build_pokec_q40_graph());

        let queries = [
            // Exact Pokec q40 shape
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE EXISTS { MATCH (f)-[:KNOWS]->(g:User) WHERE g.age = 25 AND g.gender = 0 } \
             RETURN count(f) AS friends",
            // Negated NOT EXISTS
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE NOT EXISTS { MATCH (f)-[:KNOWS]->(g:User) WHERE g.age = 25 AND g.gender = 0 } \
             RETURN count(f) AS friends",
            // Reversed direction inside EXISTS (anchor on right)
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE EXISTS { MATCH (g:User)<-[:KNOWS]-(f) WHERE g.age = 25 AND g.gender = 0 } \
             RETURN count(f) AS friends",
            // Incoming direction into f
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE EXISTS { MATCH (f)<-[:KNOWS]-(g:User) WHERE g.age = 25 } \
             RETURN count(f) AS friends",
            // Inline property map on fresh target
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE EXISTS { MATCH (f)-[:KNOWS]->(g:User {age: 25, gender: 0}) } \
             RETURN count(f) AS friends",
            // Bare PatternPred on fresh target
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE (f)-[:KNOWS]->(:User) \
             RETURN count(f) AS friends",
            // Negated PatternPred
            "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
             WHERE NOT (f)-[:KNOWS]->(:Bot) \
             RETURN count(f) AS friends",
        ];

        for q in queries {
            let got = exec_cypher(&g, q);
            let walk = exec_cypher(&g_walk, q);
            assert!(
                same_rows(&got, &walk),
                "HopExists parity mismatch on `{q}`: got={:?} walk={:?}",
                got.rows,
                walk.rows
            );
            let prof = profiled(&g, q);
            let head = prof.iter().find(|r| r.clause == 0);
            let ret = prof.iter().find(|r| r.clause == 1);
            // The folded MATCH reports the bindings it matched, which the
            // `count(f)` answer tallies (#1580), not the one folded row.
            let counted = match got.rows.as_slice() {
                [row] => match row.as_slice() {
                    [Value::Int(n)] => u64::try_from(*n).expect("a count is not negative"),
                    other => panic!("one count cell expected for `{q}`: {other:?}"),
                },
                other => panic!("one row expected for `{q}`: {other:?}"),
            };
            assert!(
                prof.len() == 2
                    && matches!(head, Some(h) if h.rows == Some(counted) && h.memory_bytes == 0)
                    && matches!(ret, Some(r) if r.time_ns == 0 && r.reads.total() == 0)
                    && !prof
                        .iter()
                        .any(|r| matches!(r.kernel, Some(KernelRung::Walker))),
                "expected folded morsel_agg (off-walker, clause 1 folded into clause 0) for `{q}`, got {:?}",
                prof.iter()
                    .map(|r| (r.clause, r.rows, r.time_ns, r.reads.total(), r.kernel))
                    .collect::<Vec<_>>()
            );
        }
    }

    /// Row-returning variant proves direct `Chain { hops: 1 }` engagement too
    /// (`LIMIT` triggers `capped_fits_chain` even on a tiny test graph).
    #[test]
    fn hop_exists_with_limit_engages_the_one_hop_chain() {
        let g = build_pokec_q40_graph();
        let g_walk = walk_only(build_pokec_q40_graph());
        let q_rows = "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
                      WHERE EXISTS { MATCH (f)-[:KNOWS]->(g:User) WHERE g.age = 25 AND g.gender = 0 } \
                      RETURN f.ID LIMIT 50";
        assert!(same_rows(
            &exec_cypher(&g, q_rows),
            &exec_cypher(&g_walk, q_rows)
        ));
        let prof_rows = profiled(&g, q_rows);
        assert!(
            prof_rows
                .iter()
                .any(|r| matches!(r.kernel, Some(KernelRung::Chain { hops: 1 }))),
            "expected Chain {{ hops: 1 }} on `{q_rows}`, got {:?}",
            prof_rows.iter().map(|r| r.kernel).collect::<Vec<_>>()
        );
    }

    /// A `$param` predicate inside the `EXISTS` prices and answers like the
    /// literal one.
    #[test]
    fn hop_exists_parameterized_predicate_matches_walker() {
        let g = build_pokec_q40_graph();
        let g_walk = walk_only(build_pokec_q40_graph());
        let q_param = "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
                       WHERE EXISTS { MATCH (f)-[:KNOWS]->(g:User) WHERE g.age = $age AND g.gender = $gender } \
                       RETURN count(f) AS friends";
        let params: BTreeMap<String, Value> = [
            ("age".to_string(), Value::Int(25)),
            ("gender".to_string(), Value::Int(0)),
        ]
        .into_iter()
        .collect();
        let got_p = try_exec_cypher_params(&g, q_param, &params).unwrap();
        let walk_p = try_exec_cypher_params(&g_walk, q_param, &params).unwrap();
        assert!(same_rows(&got_p, &walk_p));
    }

    /// A correlated predicate and a pre-bound target variable decline
    /// cleanly and match the walker.
    #[test]
    fn hop_exists_declines_cleanly_for_correlated_and_prebound_targets() {
        let g = build_pokec_q40_graph();
        let g_walk = walk_only(build_pokec_q40_graph());
        // Correlated predicate referencing outer variable `u`.
        let q_corr = "MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
                      WHERE EXISTS { MATCH (f)-[:KNOWS]->(g:User) WHERE g.age < u.age } \
                      RETURN count(f) AS friends";
        assert!(same_rows(
            &exec_cypher(&g, q_corr),
            &exec_cypher(&g_walk, q_corr)
        ));

        // Pre-bound target variable from a prior MATCH clause.
        let q_prior = "MATCH (g:User {age: 25}) \
                       MATCH (u:User {ID: 5867})-[:KNOWS]->(f:User) \
                       WHERE EXISTS { MATCH (f)-[:KNOWS]->(g) } \
                       RETURN count(f) AS friends";
        assert!(same_rows(
            &exec_cypher(&g, q_prior),
            &exec_cypher(&g_walk, q_prior)
        ));
    }
}
