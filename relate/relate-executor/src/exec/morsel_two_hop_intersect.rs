//! Bidirectional 2-hop fixed-endpoint sorted CSR intersection (REL8-1531).
//!
//! When a 2-hop `PipelineRunner` pattern `(a)-[r0]->(m)-[r1]->(b)` has bounded
//! point-seeked endpoints on both ends (`a` from `starts`, `b` from an indexed
//! row-closed property map on `h1.pattern`), expanding left-to-right visits
//! `O(sum_{m in N(a)} deg(m))` edges. Intersecting the sorted CSR adjacency
//! slices of `a` (along `h0.traverse`) and `b` (along `h1.traverse.flip()`)
//! via the shared `intersect_k_slices` kernel answers the 2-hop join in
//! `O(deg(a) + deg(b))` time while preserving `DifferentRelationships`
//! (`r0 != r1`), parallel-edge multiplicity, midpoint/endpoint filters, and
//! stage cross-filters.

use std::collections::{BTreeMap, HashSet};
use std::ops::ControlFlow;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use relate_core::{NodeId, Result, Value};
use relate_ir::{NodePattern, PathPattern};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::SelectionMask;
use crate::eval::eval;
use crate::exec::join::csr_intersect::{intersect_k_slices, CsrCache};
use crate::exec::morsel_cross_filter::StageCrossFilters;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::morsel_pipeline::{MorselChunk, PipelineRunner, PreparedHop};
use crate::exec::morsel_pipeline_sink::MorselSink;
use crate::exec::rider::BindingSink;
use crate::pattern_walk::{bind_node_stub, binding, pattern_node_ok, Binding, RelFilter, UsedRels};
use crate::row::Row;

/// Maximum endpoint cardinality on either side for bidirectional 2-hop CSR
/// intersection. Above this threshold, standard batched expansion wins.
const MAX_INTERSECT_ENDPOINTS: usize = 8;

#[cfg(test)]
static TWO_HOP_INTERSECT_ENGAGEMENTS: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn take_two_hop_intersect_engagements() -> usize {
    TWO_HOP_INTERSECT_ENGAGEMENTS.swap(0, Ordering::Relaxed)
}

/// Filter a small slice of endpoint node IDs (`<= MAX_INTERSECT_ENDPOINTS`)
/// through a `PreparedNodeFilter`, returning the surviving IDs.
fn filter_small_ids(
    ctx: ExecCtx<'_>,
    ids: &[NodeId],
    filter: &mut PreparedNodeFilter<'_>,
) -> Result<Vec<NodeId>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    ctx.graph.cancel_tick()?;
    let mut mask = SelectionMask::all_set(ids.len());
    filter.filter_batch(ctx, ids, &mut mask)?;
    let mut out = Vec::with_capacity(mask.count_ones(ids.len()));
    for (i, &id) in ids.iter().enumerate() {
        if mask.is_set(i) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Resolve an indexed inline property map on `pattern` against `row` to at
/// most `MAX_INTERSECT_ENDPOINTS` node IDs. Returns `Ok(None)` when `pattern`
/// has no indexed property seek, references a variable not bound in `row`, or
/// exceeds the endpoint cap.
fn resolve_indexed_endpoints(
    ctx: ExecCtx<'_>,
    row: &Row,
    pattern: &NodePattern,
) -> Result<Option<Vec<NodeId>>> {
    let Some(props_expr) = pattern.properties.as_ref() else {
        return Ok(None);
    };
    if pattern.labels.is_empty() || !pattern.labels_serve_by_name() {
        return Ok(None);
    }
    let mut vars = HashSet::new();
    relate_ir::expr_vars(props_expr, &mut vars);
    if !vars.iter().all(|v| row.get(v).is_some()) {
        return Ok(None);
    }
    let Value::Map(map) = eval(ctx.graph, row, props_expr, ctx.params)? else {
        return Ok(None);
    };
    if map.is_empty() {
        return Ok(None);
    }
    let labels: Vec<String> = pattern.labels.iter().map(|(l, _)| l.to_string()).collect();
    let has_index = labels.iter().any(|lbl| {
        map.keys()
            .any(|prop| ctx.graph.named_index_by_schema(lbl, prop).is_some())
    });
    if !has_index {
        return Ok(None);
    }
    let map_btree: BTreeMap<String, Value> =
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let Some(ids) =
        ctx.graph
            .lookup_nodes_upto(&labels, &map_btree, Some(MAX_INTERSECT_ENDPOINTS + 1))
    else {
        return Ok(None);
    };
    if ids.len() > MAX_INTERSECT_ENDPOINTS {
        return Ok(None);
    }
    Ok(Some(ids))
}

/// Apply midpoint filter, hop-0 and hop-1 cross-filters, compact `chunk`, and
/// hand surviving rows to `sink`.
fn flush_chunk(
    ctx: ExecCtx<'_>,
    chunk: &mut MorselChunk,
    h0_filter: &mut PreparedNodeFilter<'_>,
    cross_filters: &mut StageCrossFilters<'_>,
    sink: &mut dyn MorselSink,
) -> Result<()> {
    let n = chunk.len();
    if n == 0 {
        return Ok(());
    }
    let mut mask = SelectionMask::all_set(n);
    h0_filter.filter_batch(ctx, &chunk.nodes[1][..n], &mut mask)?;
    if mask.count_ones(n) > 0 {
        cross_filters.eval_hop(ctx, 0, chunk, &mut mask)?;
    }
    if mask.count_ones(n) > 0 {
        cross_filters.eval_hop(ctx, 1, chunk, &mut mask)?;
    }
    let surviving = mask.count_ones(n);
    if surviving == 0 {
        chunk.clear();
        return Ok(());
    }
    if surviving < n {
        let num_nodes = chunk.nodes.len();
        let num_rels = chunk.rels.len();
        chunk.compact_with_mask(&mask, num_nodes, num_rels);
    }
    sink.consume(ctx, chunk)?;
    chunk.clear();
    Ok(())
}

impl<'a> PipelineRunner<'a> {
    pub(super) fn try_two_hop_intersect(
        &mut self,
        starts: &[NodeId],
        start_filter: &mut PreparedNodeFilter<'a>,
        sink: &mut dyn MorselSink,
    ) -> Result<bool> {
        let [h0, h1] = self.core.hops.as_mut_slice() else {
            return Ok(false);
        };
        try_two_hop_csr_intersect(
            self.ctx,
            starts,
            start_filter,
            h0,
            h1,
            &mut self.core.cross_filters,
            &mut self.stage_chunks[2],
            sink,
        )
    }
}

/// Attempt to answer a 2-hop `PipelineRunner` execution via bidirectional
/// sorted CSR intersection. Returns `Ok(true)` when the far endpoint resolved
/// via a bounded indexed point seek and the entire execution was answered;
/// `Ok(false)` when the caller should fall through to normal expansion.
#[allow(clippy::too_many_arguments)]
fn try_two_hop_csr_intersect(
    ctx: ExecCtx<'_>,
    starts: &[NodeId],
    start_filter: &mut PreparedNodeFilter<'_>,
    h0: &mut PreparedHop<'_>,
    h1: &mut PreparedHop<'_>,
    cross_filters: &mut StageCrossFilters<'_>,
    chunk: &mut MorselChunk,
    sink: &mut dyn MorselSink,
) -> Result<bool> {
    if starts.len() > MAX_INTERSECT_ENDPOINTS
        || h0.expand_into.is_some()
        || h1.expand_into.is_some()
        || cross_filters.has_start_filters()
    {
        return Ok(false);
    }
    let empty = Row::new();
    let Some(raw_ends) = resolve_indexed_endpoints(ctx, &empty, h1.pattern)? else {
        return Ok(false);
    };

    #[cfg(test)]
    TWO_HOP_INTERSECT_ENGAGEMENTS.fetch_add(1, Ordering::Relaxed);

    let valid_starts = filter_small_ids(ctx, starts, start_filter)?;
    if valid_starts.is_empty() {
        return Ok(true);
    }
    let valid_ends = filter_small_ids(ctx, &raw_ends, &mut h1.filter)?;
    if valid_ends.is_empty() {
        return Ok(true);
    }

    let mut csr_cache = CsrCache::new(ctx.graph)?;
    chunk.clear();

    for &a in &valid_starts {
        if sink.halted() {
            break;
        }
        ctx.graph.cancel_tick()?;
        let sa = csr_cache.load(ctx.graph, a, h0.traverse, 0, &h0.types)?;
        if sa.is_empty() {
            continue;
        }
        for &b in &valid_ends {
            if sink.halted() {
                break;
            }
            ctx.graph.cancel_tick()?;
            let sb = csr_cache.load(ctx.graph, b, h1.traverse.flip(), 1, &h1.types)?;
            if sb.is_empty() {
                continue;
            }
            let _ = intersect_k_slices(&[sa.as_slice(), sb.as_slice()], |mid, runs| {
                for ha in runs[0] {
                    for hb in runs[1] {
                        // DifferentRelationships: edge uniqueness along the 2-hop path.
                        if ha.rid == hb.rid {
                            continue;
                        }
                        chunk.nodes[0].push(a);
                        chunk.nodes[1].push(mid);
                        chunk.nodes[2].push(b);
                        chunk.rels[0].push(ha.rid);
                        chunk.rels[1].push(hb.rid);
                        chunk.weights.push(1);
                        if chunk.is_full() {
                            flush_chunk(ctx, chunk, &mut h0.filter, cross_filters, sink)?;
                            if sink.halted() {
                                return Ok(ControlFlow::Break(()));
                            }
                        }
                    }
                }
                Ok(ControlFlow::Continue(()))
            })?;
        }
    }
    if !chunk.is_empty() && !sink.halted() {
        flush_chunk(ctx, chunk, &mut h0.filter, cross_filters, sink)?;
    }
    Ok(true)
}

/// Resolve a pattern endpoint from either an existing row binding or a bounded
/// indexed property seek against `row`. Returns `Ok(None)` to decline when the
/// endpoint requires a scan or exceeds `MAX_INTERSECT_ENDPOINTS`.
fn resolve_walk_endpoint(
    ctx: ExecCtx<'_>,
    row: &Row,
    np: &NodePattern,
) -> Result<Option<Vec<NodeId>>> {
    let raw = match binding(np, row) {
        Binding::Bound(id) => vec![id],
        Binding::Mismatch => return Ok(Some(Vec::new())),
        Binding::Unbound(_) | Binding::Anonymous => {
            let Some(ids) = resolve_indexed_endpoints(ctx, row, np)? else {
                return Ok(None);
            };
            ids
        }
    };
    let mut valid = Vec::with_capacity(raw.len());
    for id in raw {
        if pattern_node_ok(ctx.graph, id, np, row, ctx.params)? {
            valid.push(id);
        }
    }
    Ok(Some(valid))
}

fn named_nodes_distinct(n0: &NodePattern, n1: &NodePattern, n2: &NodePattern) -> bool {
    let vars = [&n0.variable, &n1.variable, &n2.variable];
    for i in 0..vars.len() {
        if let Some(a) = vars[i].as_ref() {
            for b in vars[(i + 1)..].iter().filter_map(|v| v.as_ref()) {
                if a == b {
                    return false;
                }
            }
        }
    }
    true
}

/// Bidirectional 2-hop CSR intersection for the classic walker
/// (`match_resolved_path`), covering row-dependent endpoint property maps
/// (e.g. `UNWIND [[u1, u2], ...] AS pr MATCH (x:User {ID: pr[0]})-[:KNOWS]-(m:User)-[:KNOWS]-(y:User {ID: pr[1]})`,
/// Pokec q48) and pre-bound endpoints (`WITH a, b MATCH (a)-[:R]-(m)-[:R]-(b)`).
#[allow(clippy::too_many_arguments)]
struct PlainTwoHop<'a> {
    nodes: [&'a NodePattern; 3],
    rels: [&'a relate_ir::RelPattern; 2],
    rel_filters: [&'a RelFilter; 2],
}

fn plain_two_hop_shape<'a>(
    path: &'a PathPattern,
    rel_filters: &'a [RelFilter],
) -> Option<PlainTwoHop<'a>> {
    let [n0, n1, n2] = path.nodes.as_slice() else {
        return None;
    };
    let [r0, r1] = path.rels.as_slice() else {
        return None;
    };
    let [rf0, rf1] = rel_filters else {
        return None;
    };
    if path.has_path_name()
        || !path.all_rels_plain_single()
        || r0.variable.is_some()
        || r1.variable.is_some()
        || !r0.has_no_inline_predicates()
        || !r1.has_no_inline_predicates()
        || !rf0.type_expr_static
        || !rf1.type_expr_static
        || n0.where_clause.is_some()
        || n1.where_clause.is_some()
        || n2.where_clause.is_some()
        || !named_nodes_distinct(n0, n1, n2)
    {
        return None;
    }
    Some(PlainTwoHop {
        nodes: [n0, n1, n2],
        rels: [r0, r1],
        rel_filters: [rf0, rf1],
    })
}

pub(crate) fn try_walk_two_hop_csr_intersect(
    ctx: ExecCtx<'_>,
    path: &PathPattern,
    rel_filters: &[RelFilter],
    row: &Row,
    used: &UsedRels,
    sink: &mut dyn BindingSink,
) -> Result<bool> {
    let Some(PlainTwoHop {
        nodes: [n0, n1, n2],
        rels: [r0, r1],
        rel_filters: [rf0, rf1],
    }) = plain_two_hop_shape(path, rel_filters)
    else {
        return Ok(false);
    };

    let bound_mid = match binding(n1, row) {
        Binding::Bound(id) => Some(id),
        Binding::Mismatch => return Ok(true),
        Binding::Unbound(_) | Binding::Anonymous => None,
    };

    let Some(valid_starts) = resolve_walk_endpoint(ctx, row, n0)? else {
        return Ok(false);
    };
    let Some(valid_ends) = resolve_walk_endpoint(ctx, row, n2)? else {
        return Ok(false);
    };

    #[cfg(test)]
    TWO_HOP_INTERSECT_ENGAGEMENTS.fetch_add(1, Ordering::Relaxed);

    if valid_starts.is_empty() || valid_ends.is_empty() {
        return Ok(true);
    }

    let mut csr_cache = CsrCache::new(ctx.graph)?;
    for &a in &valid_starts {
        if sink.halted() {
            break;
        }
        ctx.graph.cancel_tick()?;
        let sa = csr_cache.load(ctx.graph, a, r0.direction, 0, &rf0.types)?;
        if sa.is_empty() {
            continue;
        }
        for &b in &valid_ends {
            if sink.halted() {
                break;
            }
            ctx.graph.cancel_tick()?;
            let sb = csr_cache.load(ctx.graph, b, r1.direction.flip(), 1, &rf1.types)?;
            if sb.is_empty() {
                continue;
            }
            let _ = intersect_k_slices(&[sa.as_slice(), sb.as_slice()], |mid, runs| {
                if let Some(bm) = bound_mid {
                    if mid != bm {
                        return Ok(ControlFlow::Continue(()));
                    }
                }
                if !pattern_node_ok(ctx.graph, mid, n1, row, ctx.params)? {
                    return Ok(ControlFlow::Continue(()));
                }
                for ha in runs[0] {
                    if used.contains(ha.rid) {
                        continue;
                    }
                    for hb in runs[1] {
                        if ha.rid == hb.rid || used.contains(hb.rid) {
                            continue;
                        }
                        let mut out_row = row.clone();
                        if let Some(v) = n0.variable.as_ref() {
                            if out_row.get_name(v).is_none() {
                                out_row.insert(v.to_string(), bind_node_stub(ctx.graph, a));
                            }
                        }
                        if let Some(v) = n1.variable.as_ref() {
                            if out_row.get_name(v).is_none() {
                                out_row.insert(v.to_string(), bind_node_stub(ctx.graph, mid));
                            }
                        }
                        if let Some(v) = n2.variable.as_ref() {
                            if out_row.get_name(v).is_none() {
                                out_row.insert(v.to_string(), bind_node_stub(ctx.graph, b));
                            }
                        }
                        let mut out_used = used.clone();
                        out_used.insert(ha.rid);
                        out_used.insert(hb.rid);
                        sink.offer(ctx.graph, out_row, &out_used)?;
                        if sink.halted() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                }
                Ok(ControlFlow::Continue(()))
            })?;
        }
    }
    Ok(true)
}
