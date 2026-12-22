//! The funnel's two streaming entries: [`node_candidate_stream`] (the scan
//! tail materializes the label lookup's id list) and
//! [`node_candidate_stream_streaming`] (the scan tail streams the label
//! union). One body, one `ScanTail` policy argument — the entries differ
//! only in what an unserved ask returns.

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::{Expr, NodePattern};

use super::{binding_arm_stream, counted, Ask, CandidateStream, ScanTail, Stop};
use crate::overlay::ExecGraph;
use crate::pattern_walk::binding;
use crate::row::Row;

/// The one body both streaming entries run: the unbounded binding arm
/// under the caller's scan-tail policy, counted the same either way.
fn stream_with_tail(
    graph: &ExecGraph<'_>,
    np: &NodePattern,
    row: &Row,
    params: &BTreeMap<String, Value>,
    conjuncts: &[Expr],
    tail: ScanTail,
) -> Result<CandidateStream> {
    counted(
        || {
            binding_arm_stream(
                binding(np, row),
                np,
                Ask {
                    conjuncts,
                    stop: Stop::Unbounded,
                },
                tail,
                graph,
                row,
                params,
            )
        },
        |stream| match stream {
            CandidateStream::AllNodes
            | CandidateStream::IdRange(_)
            | CandidateStream::LabelIdRange { .. }
            | CandidateStream::LabelUnion(_) => 0,
            CandidateStream::Ids(ids) => ids.len(),
        },
    )
}

/// [`node_candidates`](super::node_candidates) returning
/// [`CandidateStream::AllNodes`] instead of materializing
/// `graph.all_node_ids()` when the scan tail falls through to a full-store
/// scan. Consumers that stream `AllNodes` chunks are responsible for
/// bumping [`crate::ctx::count_node_reads`] per emitted chunk so PROFILE
/// Db Hits stays exact and reflects early `LIMIT` termination.
pub(crate) fn node_candidate_stream(
    graph: &ExecGraph<'_>,
    np: &NodePattern,
    row: &Row,
    params: &BTreeMap<String, Value>,
    conjuncts: &[Expr],
) -> Result<CandidateStream> {
    stream_with_tail(graph, np, row, params, conjuncts, ScanTail::Materialize)
}

/// [`node_candidate_stream`] with a streaming scan tail: when no seek
/// serves the pattern, the answer is the label union (or the all-nodes
/// scan) instead of the materialized id list. A caller that prices a
/// served id list against the population — the filter-first vector scan's
/// engagement bound reads a served list's length as the filter's
/// selectivity estimate — keeps the two distinguishable: a materialized
/// whole-label pass would read as "the filter keeps everything", which a
/// label pass never claims. The streaming tail never narrows by the
/// pattern's property map; as with every `CandidateStream`, the consumer
/// re-checks each candidate.
pub(crate) fn node_candidate_stream_streaming(
    graph: &ExecGraph<'_>,
    np: &NodePattern,
    row: &Row,
    params: &BTreeMap<String, Value>,
    conjuncts: &[Expr],
) -> Result<CandidateStream> {
    stream_with_tail(graph, np, row, params, conjuncts, ScanTail::Stream)
}
