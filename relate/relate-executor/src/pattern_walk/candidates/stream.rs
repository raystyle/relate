//! Streaming node-candidate source ([`CandidateStream`]) and its bounded-batch
//! label-union and id-range drivers (ADR-0555, REL8-3014).

use std::ops::ControlFlow;

use relate_core::{NodeId, Result};

use crate::overlay::ExecGraph;

use super::seek::IdBounds;

/// Candidate source returned by [`super::node_candidate_stream`]: a streaming
/// full-store scan (`AllNodes`, avoiding an `O(|V|)` id vector), a streaming
/// bounded id-range scan (`IdRange`), a streaming `O(1)`-memory deduplicated
/// union of per-label scans (`LabelUnion`), or a concrete id list served by an
/// index, label scan, or bound variable.
pub(crate) enum CandidateStream {
    AllNodes,
    IdRange(IdBounds),
    LabelIdRange {
        lid: Option<relate_names::LabelId>,
        label: String,
        bounds: IdBounds,
    },
    LabelUnion(Vec<String>),
    Ids(Vec<NodeId>),
}

impl CandidateStream {
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Ids(ids) => ids.is_empty(),
            Self::LabelUnion(labels) => labels.is_empty(),
            Self::IdRange(bounds) | Self::LabelIdRange { bounds, .. } => bounds.is_empty(),
            Self::AllNodes => false,
        }
    }

    /// Visit candidates in bounded slices of at most `chunk_size`, stopping
    /// early on `ControlFlow::Break(())`. For `AllNodes`, `IdRange`, and
    /// `LabelUnion`, bumps `count_node_reads` per emitted chunk so PROFILE Db
    /// Hits stays exact and reflects early `LIMIT` termination.
    pub(crate) fn for_each_batch(
        &self,
        graph: &ExecGraph<'_>,
        chunk_size: usize,
        mut f: impl FnMut(&[NodeId]) -> Result<ControlFlow<()>>,
    ) -> Result<()> {
        let step = chunk_size.max(1);
        match self {
            Self::AllNodes => graph.for_each_node_chunk(step, |chunk| {
                crate::ctx::count_node_reads(chunk.len() as u64);
                f(chunk)
            }),
            Self::IdRange(bounds) => {
                if bounds.is_empty() {
                    return Ok(());
                }
                let range = bounds.to_scan_range(graph.base().node_scan_span());
                let mut filtered = Vec::new();
                graph.for_each_node_chunk_in_range(range, step, None, |chunk| {
                    if chunk.iter().all(|&id| bounds.contains(id)) {
                        crate::ctx::count_node_reads(chunk.len() as u64);
                        f(chunk)
                    } else {
                        filtered.clear();
                        filtered.extend(chunk.iter().copied().filter(|&id| bounds.contains(id)));
                        if filtered.is_empty() {
                            return Ok(ControlFlow::Continue(()));
                        }
                        crate::ctx::count_node_reads(filtered.len() as u64);
                        f(&filtered)
                    }
                })
            }
            Self::LabelIdRange { lid, label, bounds } => {
                let Some((min, max)) = bounds.bounds_pair() else {
                    return Ok(());
                };
                let range = crate::graph::LabelIdRange {
                    min,
                    max,
                    direction: crate::graph::Extremum::Min,
                };
                graph.for_each_label_chunk_in_bounds(*lid, label, range, step, |chunk| {
                    crate::ctx::count_node_reads(chunk.len() as u64);
                    f(chunk)
                })
            }
            Self::LabelUnion(labels) => stream_label_union(graph, labels, step, f),
            Self::Ids(ids) => {
                for batch in ids.chunks(step) {
                    if let ControlFlow::Break(()) = f(batch)? {
                        break;
                    }
                }
                Ok(())
            }
        }
    }
}

/// Stream the deduplicated union of `labels` in bounded batches of `step` ids
/// with `O(1)` auxiliary deduplication memory (ADR-0555): label `i` skips any
/// node already carrying any prior non-empty label `j < i` via an `O(1)`
/// `has_label` check rather than building a hash set.
pub(super) fn stream_label_union(
    graph: &ExecGraph<'_>,
    labels: &[String],
    step: usize,
    mut f: impl FnMut(&[NodeId]) -> Result<ControlFlow<()>>,
) -> Result<()> {
    let mut prior: Vec<(&str, Option<relate_names::LabelId>)> = Vec::with_capacity(labels.len());
    let mut buf = Vec::with_capacity(step);
    for label in labels {
        let ids = graph.live_node_ids_with_label(label);
        if ids.is_empty() {
            continue;
        }
        let _retained = graph.retain_bytes(
            u64::try_from(std::mem::size_of_val(ids.as_slice()))
                .expect("label ids bytes fit in u64"),
        )?;
        if prior.is_empty() {
            for batch in ids.chunks(step) {
                graph.cancel_tick()?;
                crate::ctx::count_node_reads(batch.len() as u64);
                if let ControlFlow::Break(()) = f(batch)? {
                    return Ok(());
                }
            }
        } else {
            for &id in &ids {
                graph.cancel_tick()?;
                let seen_earlier = prior
                    .iter()
                    .any(|&(prior_name, prior_lid)| match prior_lid {
                        Some(lid) => graph.node_has_label_id(id, lid, prior_name) == Some(true),
                        None => graph.node_has_uninterned_label(id, prior_name) == Some(true),
                    });
                if seen_earlier {
                    continue;
                }
                buf.push(id);
                if buf.len() == step {
                    crate::ctx::count_node_reads(buf.len() as u64);
                    let flow = f(&buf)?;
                    buf.clear();
                    if let ControlFlow::Break(()) = flow {
                        return Ok(());
                    }
                }
            }
            if !buf.is_empty() {
                crate::ctx::count_node_reads(buf.len() as u64);
                let flow = f(&buf)?;
                buf.clear();
                if let ControlFlow::Break(()) = flow {
                    return Ok(());
                }
            }
        }
        let lid = graph.base().interned_label_id(label);
        prior.push((label.as_str(), lid));
    }
    Ok(())
}
