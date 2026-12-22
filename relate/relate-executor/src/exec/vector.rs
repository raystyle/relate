//! Vector-index scan orchestration: the operand, the stored-config read (`stored_config`, the create side's
//! mirror in `super::ddl_options`), and the per-candidate scoring the
//! SEARCH clause machinery (`super::search`) layers over the crate-root
//! similarity kernels ([`crate::vector_similarity`]) and the shared scan
//! contract — the index population, ranked ordering and bounded top-k
//! window — in [`crate::exec::candidates`]. The CIP-240 filter subsystem
//! lives in [`super::search_filters`].

use std::collections::BTreeMap;

use relate_core::{Error, Result, Value};
use relate_ir::SearchIndexSpec;
use relate_model::EntityKind;

use crate::ctx::ExecCtx;
use crate::exec::candidates::{
    node_population_ids, node_population_ids_in, ranked_candidates, resolve_search_index, TopWindow,
};
use crate::exec::count_vector_scan;
use crate::exec::ddl_options::index_config;
use crate::exec::search_filters::{
    entity_filters_pass, id_allowlist, prepare_search_filters, PreparedSearchFilter,
};
use crate::metrics::VectorScanCounters;
use crate::overlay::ExecGraph;
use crate::row::Row;
use crate::vector_config::{
    QuantizationType, StorableMetric, StoredVectorConfig, COMPANION_MIN_EXPANSION,
};
use crate::vector_rabitq::CompanionQuery;
use crate::vector_similarity::{value_coords, CandidateCoords, PreparedQuery};

// The exact-rerank policy (the rerank width and the `Reranker`) lives in its
// own child module so the scan orchestration here stays one concern.
mod exact_pool;
#[cfg(test)]
mod exact_scan_tests;
mod filter_first;
mod rerank;

use filter_first::FilterFirstInput;
use rerank::Reranker;

// The exact-scan seam's reader: the counter lives in the child module beside
// the one pool drive that bumps it (line 74's rerank re-export is the same
// shape), keeping the crate's one public path
// (`relate_executor::take_vector_parallel_scans`).
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub use exact_pool::take_vector_parallel_scans;

// The filter-first seam's reader: the engagement counter lives beside the
// one fused pool drive that bumps it, keeping the crate's one public path
// (`relate_executor::take_vector_filter_first_scans`).
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub use exact_pool::{
    take_vector_filter_first_parallel_scans, take_vector_filter_first_scans,
    take_vector_identity_narrowed_scans,
};
// The filter-first companion seam's reader (ADR-0893): the counter lives
// beside the mask build's module, keeping the crate's one public path
// (`relate_executor::take_vector_filter_first_companion_scans`).
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub use filter_first::take_vector_filter_first_companion_scans;

// The plan-time eligibility gate (ADR-0894) lives beside the runtime gate
// it is the static half of; this re-export keeps the crate's one public
// path (`relate_executor::filter_first_plan_eligible`).
pub use filter_first::filter_first_plan_eligible;

// The exact-rerank seam's reader: the counter lives in the child module beside
// the one rescore that bumps it, and this re-export keeps the crate's one
// public path (`relate_executor::take_vector_companion_reranked_rows`).
#[cfg(feature = "test-hooks")]
pub use rerank::take_vector_companion_reranked_rows;

pub(crate) fn vector_operand(value: &Value) -> Result<Option<Vec<f64>>> {
    // The query side converts once per search (ADR-0256), classifying the
    // carrier through the shared `value_coords` reader (ADR-0706) while
    // applying the query-side numeric policy per variant: a packed VECTOR
    // widens out of its family, a list reads numeric entries via
    // `Value::as_number` so non-finite floats reach
    // `PreparedQuery::prepare_for_metric` and carry the `ArgumentError` class
    // instead of collapsing onto a non-numeric `TypeError`.
    if matches!(value, Value::Null) {
        return Ok(None);
    }
    let Some(coords) = value_coords(value) else {
        return Err(Error::ty(
            "InvalidValueType: vector search requires a numeric list or VECTOR",
        ));
    };
    let values = match coords {
        CandidateCoords::Vector(coords) => coords.to_f64_vec(),
        CandidateCoords::List(list) => list
            .iter()
            .map(Value::as_number)
            .collect::<Option<Vec<f64>>>()
            .ok_or_else(|| Error::ty("InvalidValueType: vector coordinates must be numbers"))?,
    };
    if values.is_empty() {
        return Err(Error::ty(
            "InvalidValueType: vector search requires a non-empty vector",
        ));
    }
    Ok(Some(values))
}

/// One drift contract for every invalid stored index option: the
/// create-time validation (`super::ddl_options::create_config`)
/// rejects these shapes on input, so a stored entry that still carries
/// one is catalog drift, never a silently unconfigured index.
fn invalid_index_option(index_name: &str) -> Error {
    Error::execution(format!(
        "InvalidIndexDefinition: vector index {index_name} has an invalid indexConfig option"
    ))
}

/// The stored read of a vector index's options: navigate the outer
/// `indexConfig` (the one [`index_config`] boundary, shared with the
/// create side) and reuse the root schema's stored read
/// ([`crate::vector_config::parse_stored_config`], the one parse plus
/// its legacy fold), mapping any failure onto the drift contract — a
/// stored entry a CREATE would have rejected is catalog drift.
fn stored_config(
    options: &BTreeMap<String, Value>,
    index_name: &str,
) -> Result<StoredVectorConfig> {
    // Absent is the parse over the empty config (the documented
    // defaults), and every failure folds onto the drift contract —
    // through the stored read's parse, whose one legacy fold keeps
    // indexes older builds created queryable.
    let config = index_config(options)
        .map_err(|_| invalid_index_option(index_name))?
        .unwrap_or_default();
    crate::vector_config::parse_stored_config(&config).map_err(|_| invalid_index_option(index_name))
}

/// The catalog-descriptor phase: fetch the index detail and options,
/// validate the kind, `indexConfig` leaves, query dimension, and
/// metric-specific query domain (finiteness, and positive finite L2 norm for
/// cosine), and hoist the per-search [`PreparedQuery`] — everything the scan
/// needs before a candidate is ever scored.
pub(crate) fn resolve_vector_index<'a>(
    graph: &ExecGraph<'_>,
    index_name: &str,
    query: &'a [f64],
) -> Result<VectorScan<'a>> {
    // The shared SEARCH index resolution (stellar round 3, std-6): the
    // schema read, the missing-index policy, and the wrong-kind
    // rejection are the one spelling in `exec::candidates`, shared with
    // the fulltext path.
    let (detail, options) =
        resolve_search_index(graph, index_name, crate::redo::IndexKindSpec::Vector)?;
    let config = stored_config(&options, index_name)?;
    if let Some(configured) = config.dimension.filter(|d| *d != query.len()) {
        return Err(Error::vector_dimension_mismatch(
            index_name,
            configured,
            query.len(),
        ));
    }
    let metric = config.metric;
    // Validate the query vector for the index's metric and hoist its
    // per-search facts once (ADR-0256): a zero-norm or non-finite cosine
    // query is rejected here before any candidate scan or companion lookup.
    let query = PreparedQuery::prepare_for_metric(metric, query)?;
    // A vector index always indexes exactly one property (catalog DDL
    // invariant) — no fabricated empty property name, and a drifted
    // multi-property detail fails loudly instead of first() quietly
    // picking a winner (stellar round 1, std-5).
    let [property] = detail.properties.as_slice() else {
        return Err(Error::execution(format!(
            "InvalidIndexDefinition: vector index {index_name} must index exactly one property"
        )));
    };
    let property = property.clone();
    // The companion serves a BINARY-quantized index unless the engine switch
    // disables it (the default is on, ADR-0424); its rerank width is the
    // stored expansion factor, floored at [`COMPANION_MIN_EXPANSION`] and
    // ceilinged by the parse's `COMPANION_MAX_EXPANSION` admission (the
    // stored read already rejected an out-of-domain value as catalog drift,
    // so this trusts it). [`companion_eligible`] folds in the test-hooks label
    // allow-list behind its own signature.
    let companion_expansion = (config.quantization == QuantizationType::Binary
        && crate::vector_config::companion_eligible(&detail.labels))
    .then(|| {
        config
            .expansion
            .map_or(COMPANION_MIN_EXPANSION, |f| f.max(COMPANION_MIN_EXPANSION))
    });
    Ok(VectorScan {
        detail,
        property,
        metric,
        companion_expansion,
        query,
    })
}

/// The resolved facts one vector scan needs, from the one canonical
/// resolver ([`resolve_vector_index`]): the catalog detail (whose
/// relationship flag is the entity kind's fact — one derivation,
/// [`crate::redo::IndexDetailSpec::entity_kind`] — and whose labels gate
/// the population), the single indexed property, the stored similarity
/// metric, and the metric-validated [`PreparedQuery`].
pub(crate) struct VectorScan<'a> {
    pub(crate) detail: crate::redo::IndexDetailSpec,
    pub(crate) property: String,
    pub(crate) metric: StorableMetric,
    /// The binary companion's rerank-width multiplier, when this search may
    /// use the companion: the index is BINARY-quantized and the engine switch
    /// did not disable it (the default is on, ADR-0424). `None` keeps the
    /// exact paths.
    pub(crate) companion_expansion: Option<f64>,
    /// The metric-validated query facts, hoisted once by
    /// [`resolve_vector_index`] so no scan can bypass query validation.
    pub(crate) query: PreparedQuery<'a>,
}

/// The SEARCH clause's vector candidate generation — the fulltext
/// orchestration's twin ([`super::fulltext::index_candidates`]): index
/// resolution, the CIP-240 decomposed predicates prepared against the
/// input row, the similarity scan, survivor materialization. The
/// preparation returns the entity kind with the prepared predicates —
/// the one derivation — and the returned candidates materialize with
/// that kind.
pub(crate) fn index_candidates(
    ctx: ExecCtx<'_>,
    index: &SearchIndexSpec,
    binding_var: &relate_names::SmallName,
    input: &Row,
    query: &[f64],
    window: usize,
) -> Result<(EntityKind, Vec<(Value, f64)>)> {
    let ExecCtx { graph, params, .. } = ctx;
    let scan = resolve_vector_index(graph, &index.index_name, query)?;
    let (kind, prepared) =
        prepare_search_filters(&index.filters, &scan.detail, graph, input, params)?;
    let prefilter = FilterFirstInput { binding_var, input };
    let candidates = scan_candidates(ctx, &scan, window, &prepared, Some(prefilter))?;
    Ok((kind, candidates))
}

/// The bare similarity scan over resolved facts: every live entity the
/// index's population covers, scored per candidate and gated by the
/// prepared filters, the best `limit` survivors materialized through the
/// one ranked composition. The entity kind and validated query live on
/// `scan` — one derivation every caller already holds.
pub(crate) fn scan_candidates(
    ctx: ExecCtx<'_>,
    scan: &VectorScan<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
    prefilter: Option<FilterFirstInput<'_>>,
) -> Result<Vec<(Value, f64)>> {
    let graph = ctx.graph;
    let kind = scan.detail.entity_kind();
    // ADR-0424: the binary companion answers when it can serve this view
    // exactly; otherwise the exact `Value` sweep runs unchanged. The serving
    // path is recorded against the clause (PROFILE's vector-scan counters),
    // so the companion's decline is observable, not inferred.
    let companion = companion_window(ctx, scan, limit, filters, prefilter.as_ref())?;
    let (top, served) = match companion {
        // `masked` is the companion arm's filter-first engagement fact
        // (ADR-0893, ADR-0894): the survivor mask served the sweep. A
        // declined companion (the mask built and discarded included)
        // reports `filter_first: 0`.
        Some((top, masked)) => (
            top,
            VectorScanCounters {
                companion: 1,
                filter_first: masked as u64,
                ..VectorScanCounters::default()
            },
        ),
        None => {
            let (top, filter_first) = value_window(ctx, scan, limit, filters, prefilter)?;
            (
                top,
                VectorScanCounters {
                    value_scan: 1,
                    filter_first: filter_first as u64,
                    ..VectorScanCounters::default()
                },
            )
        }
    };
    count_vector_scan(served);
    // The survivors materialize through the one ranked composition
    // (exec::candidates), with the index's own kind.
    Ok(ranked_candidates(graph, kind, top.into_sorted_rows()))
}

/// The exact `Value` sweep (ADR-0256): the top-k window filled from the
/// index's population — every live entity the index covers, already gated by
/// the population's own per-kind label/type policies — scored per candidate
/// and filter-gated. It is the companion's fallback. Node indexes read one
/// property per id (ADR-0706 decision 3) and only the ≤ limit survivors
/// become entities in `scan_candidates`'s tail; a `WITH` filter reads a
/// node's other properties only for a row the window would keep.
/// Relationship indexes sweep the population's records. The returned flag is
/// the filter-first engagement fact (ADR-0894): `true` exactly when the
/// pre-filter arm served the window, so PROFILE's `VectorScanFilterFirst`
/// counter reports the runtime decision the static EXPLAIN marker cannot.
fn value_window(
    ctx: ExecCtx<'_>,
    scan: &VectorScan<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
    prefilter: Option<FilterFirstInput<'_>>,
) -> Result<(TopWindow, bool)> {
    let graph = ctx.graph;
    match scan.detail.entity_kind() {
        EntityKind::Relationship => Ok((
            exact_pool::relationship_window(graph, scan, limit, filters)?,
            false,
        )),
        EntityKind::Node => {
            // The filter-first pass (ADR-0892): an
            // eligible filtered search pre-reduces the candidate stream on
            // the filter's properties before scoring, fused into the one
            // pool pass; a decline (ineligible shape or the engagement
            // bound) falls through to the whole-population scan.
            if let Some(input) = prefilter {
                if let Some(top) = filter_first::run(ctx, scan, input, limit, filters)? {
                    return Ok((top, true));
                }
            }
            // Node indexes (ADR-0706 decision 3): one single-key read per id,
            // never the per-candidate full-map rebuild; the node's other
            // properties are read only when a filter must see a row the
            // window would keep. The population is enumerated once and handed
            // to the one exact-scan body, which the pool or the serial
            // fallback drives (ADR-0879).
            // An identity filter (`id(n) IN $ids`, `n IN $nodes`) bounds the
            // candidates to its set: probe those ids instead of enumerating
            // the label, so the scan costs the allowlist, not the population.
            let ids = id_allowlist(filters)
                .and_then(|allowed| node_population_ids_in(graph, &scan.detail, allowed))
                .inspect(|_| exact_pool::note_identity_narrowed_scan(&scan.detail.labels))
                .unwrap_or_else(|| node_population_ids(graph, &scan.detail));
            Ok((
                exact_pool::node_window(ctx, &ids, scan, limit, filters)?,
                false,
            ))
        }
    }
}

/// The filter gate of an enumerated node: `true` with no filters (no
/// read), otherwise the node's record read once for
/// `search_filter_passes` — the shared kind-aware gate
/// (`entity_filters_pass`) named for this scan's own call sites, its
/// node arm. The `Value` sweep and the companion scan share it.
fn node_filters_pass(
    graph: &ExecGraph<'_>,
    id: i64,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<bool> {
    entity_filters_pass(graph, EntityKind::Node, id, filters)
}

/// The exact-view gate the companion's serve path uses (ADR-0424): exactly
/// one label on a node index, and a view with no uncommitted writes of the
/// reader's own. Returns the label whose population the companion serves.
fn single_label_exact_view<'a>(
    graph: &ExecGraph<'_>,
    detail: &'a crate::redo::IndexDetailSpec,
) -> Option<&'a str> {
    let [label] = detail.labels.as_slice() else {
        return None;
    };
    (!detail.relationship && graph.has_no_pending_writes()).then_some(label.as_str())
}

/// The binary-companion scan (ADR-0424, ADR-0801): stage 1 estimates every
/// coded row's score by AND-and-popcount and keeps the best `expansion x
/// limit` by estimate (filters keep their pre-ranking semantics: a row's
/// filters are read only when the window would retain it); stage 2 rescores
/// those survivors, and every carrier the companion could not code, with the
/// exact kernel from the stored coordinates. That is the standard approximate
/// design — overfetch, then an exact rerank of the overfetch, nothing after —
/// so the returned ids are approximate and the width sets recall while every
/// returned score is exact (ADR-0801). `None` when the companion cannot serve
/// this search (it is off for the index, a relationship or multi-label index,
/// a view with uncommitted writes, a query it cannot code, or a declined
/// build); the caller then takes the exact `Value` scan.
///
/// The filter-first arm (ADR-0893): an eligible filtered search builds the
/// filter's exact survivor set as a `SemiMask` before the sweep, and stage 1
/// gates each coded row's popcount on it — bit-identical to the score-first
/// companion's answer, at ~the survivors' popcount cost.
fn companion_window(
    ctx: ExecCtx<'_>,
    scan: &VectorScan<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
    prefilter: Option<&FilterFirstInput<'_>>,
) -> Result<Option<(TopWindow, bool)>> {
    let graph = ctx.graph;
    let VectorScan {
        detail,
        property,
        companion_expansion,
        query: prepared,
        ..
    } = scan;
    let Some(expansion) = *companion_expansion else {
        return Ok(None);
    };
    let Some(label) = single_label_exact_view(graph, detail) else {
        return Ok(None);
    };
    // The survivor mask, when the filter-first arm engages (ADR-0893);
    // `None` is the score-first sweep. Built before the companion serve —
    // it reads the funnel and the graph, never the companion. The returned
    // flag is the engagement fact PROFILE's `VectorScanFilterFirst`
    // counter reads (ADR-0894): `true` exactly when the mask served the
    // sweep — a declined companion (the mask built and discarded
    // included) reports `false`.
    let mask = match prefilter {
        Some(input) => filter_first::companion_mask(ctx, scan, input, filters)?,
        None => None,
    };
    let masked = mask.is_some();
    let dim = prepared.dimension();
    // A cancelled build returns the typed cancellation error instead of the
    // exact answer: the statement stops at the build's chunk boundary
    // (ADR-0111), never after a multi-second build other searches wait
    // behind.
    let served: Result<Option<Result<TopWindow>>> = graph.base().with_vector_companion(
        label,
        property,
        graph.snapshot_ts(),
        dim,
        graph.cancel_token(),
        |c| {
            let query =
                CompanionQuery::new(c.rotation(), c.centroid(), prepared.coords(), c.seed())?;
            Some(companion_scan(
                graph,
                c,
                &query,
                scan,
                limit,
                expansion,
                filters,
                mask.as_ref(),
            ))
        },
    );
    // The outer error is the statement's cancellation, the inner the scan's:
    // `transpose` merges them into one propagation.
    Ok(served?.transpose()?.map(|top| (top, masked)))
}

/// The two stages over one served companion; see [`companion_window`].
#[allow(clippy::too_many_arguments)]
fn companion_scan(
    graph: &ExecGraph<'_>,
    companion: &crate::graph::VectorCompanion,
    query: &CompanionQuery,
    scan: &VectorScan<'_>,
    limit: usize,
    expansion: f64,
    filters: &[PreparedSearchFilter<'_>],
    mask: Option<&crate::exec::join::semi_mask::SemiMask>,
) -> Result<TopWindow> {
    let VectorScan {
        property,
        metric,
        query: prepared,
        ..
    } = scan;
    let mut reranker = Reranker::new(graph, property, *metric, query, prepared, filters, limit);
    // Stage 1: the estimated window (the overfetch). Stage 2: the exact scores
    // of those survivors and of the uncodable carriers, and nothing after —
    // the overfetch window is the whole approximate contract (ADR-0801). The
    // rerank policy owns both loops, their cancellation charge, and the
    // test-hooks counter (which increments at the rescore itself). Under the
    // mask, stage 1 skips non-survivors' popcounts and the uncodable
    // carriers are gated before their exact read (ADR-0893).
    let survivors = reranker.estimate_window(companion, expansion, mask)?;
    reranker.rerank_window(survivors)?;
    // One decision on the mask: the masked arm gates the uncodable
    // carriers before their exact read and notes the engagement.
    match mask {
        Some(mask) => {
            reranker.rescore_all(companion.exact_ids().filter(|id| mask.contains(*id)))?;
            filter_first::note_filter_first_companion_scan(&scan.detail.labels);
        }
        None => reranker.rescore_all(companion.exact_ids())?,
    }
    Ok(reranker.into_top())
}

// The companion's ignored measurement sweep (recall/latency over synthetic
// and real corpora): test-only, a child of this module so it sees the private
// rerank policy, never part of a shipped build or CI.
#[cfg(test)]
mod vector_rabitq_sweep_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The companion's O(population) loops poll the statement's cancellation
    /// token (ADR-0111, the resource-consumption guard): a cancelled search
    /// served from a built companion stops at the chunk boundary instead of
    /// scanning the population. The companion is built first on an
    /// uncancelled view, so the cancelled run exercises the serve path and
    /// the scan's own poll — not the build's poll.
    #[test]
    fn a_cancelled_companion_search_stops_before_scoring_the_population() {
        use std::collections::BTreeMap;

        use relate_core::CancelToken;

        use crate::exec::test_support::exec_autocommit;
        use crate::graph::Graph;

        let g = Graph::default();
        exec_autocommit(&g, "CREATE VECTOR INDEX vidx FOR (n:Doc) ON (n.emb)").unwrap();
        g.begin_write().unwrap();
        for i in 0..2_048usize {
            g.create_node(
                vec!["Doc".into()],
                BTreeMap::from([(
                    "emb".into(),
                    Value::List(vec![Value::Float(1.0), Value::Float(i as f64)].into()),
                )]),
            )
            .unwrap();
        }
        g.commit_write();
        let query = vec![1.0, 0.0];

        // Build the companion with no cancellation.
        {
            let view = ExecGraph::read(&g);
            let params = BTreeMap::new();
            let ctx = ExecCtx::new(&view, &params);
            let scan = resolve_vector_index(&view, "vidx", &query).unwrap();
            // The DDL default factor (3.0) is raised to the measured floor:
            // the width, not a closing pass, is the recall contract
            // (ADR-0801).
            assert_eq!(
                scan.companion_expansion,
                Some(COMPANION_MIN_EXPANSION),
                "the BINARY index engages the companion at the floor"
            );
            assert_eq!(
                scan_candidates(ctx, &scan, 10, &[], None).unwrap().len(),
                10
            );
        }

        // Serve the cached companion under a cancelled token: the scan polls
        // and stops before scoring the population.
        let token = CancelToken::new();
        token.cancel();
        let view = ExecGraph::read(&g).with_cancel(Some(&token));
        let params = BTreeMap::new();
        let ctx = ExecCtx::new(&view, &params);
        let scan = resolve_vector_index(&view, "vidx", &query).unwrap();
        let error = scan_candidates(ctx, &scan, 10, &[], None).unwrap_err();
        assert_eq!(error, relate_core::Error::cancelled());
    }

    /// The companion arm's `filter_first` counter reads the SERVE, not the
    /// mask build (ADR-0893, ADR-0894): a reader pinned older than the
    /// companion's build builds the survivor mask (the funnel serves the
    /// filter at its snapshot), the companion refuses the stale read
    /// (`SlotAccess::Refuse`), and the search falls to the exact
    /// filter-first arm — the masked-companion engagement counter stays at
    /// zero while the exact arm's bumps.
    #[test]
    fn a_mask_built_for_a_refused_companion_claims_no_engagement() {
        use std::collections::BTreeMap;

        use relate_ir::{SearchFilterPred, SearchOp};

        use crate::exec::search_filters::prepare_search_filters;
        use crate::exec::test_support::exec_autocommit;
        use crate::graph::Graph;

        const LABEL: &str = "FfCompRefuseDoc";
        let g = Graph::default();
        exec_autocommit(
            &g,
            &format!(
                "CREATE VECTOR INDEX vidx FOR (n:{LABEL}) ON (n.emb) WITH [n.u] \
                 OPTIONS {{indexConfig: {{`vector.dimensions`: 128}}}}"
            ),
        )
        .unwrap();
        g.begin_write().unwrap();
        for i in 0..512usize {
            let coords: Vec<Value> = (0..128)
                .map(|k| Value::Float(((i + k) % 5) as f64))
                .collect();
            g.create_node(
                vec![LABEL.into()],
                BTreeMap::from([
                    ("emb".into(), Value::List(coords.into())),
                    ("u".into(), Value::Int((i as i64) % 100)),
                ]),
            )
            .unwrap();
        }
        g.commit_write();
        let pinned_ts = g.commit_ts();
        let query = vec![1.0; 128];
        let raw = [SearchFilterPred::Comparison {
            property: "u".into(),
            op: SearchOp::Eq,
            rhs: relate_ir::Expr::RuntimeValue(Value::Int(3)),
        }];
        // One filtered search: 6 of 512 survive (`i % 100 == 3` over
        // 0..512), under the d = 128 bound (f*_comp . N = 14).
        let search = |view: &ExecGraph<'_>| {
            let params = BTreeMap::new();
            let ctx = ExecCtx::new(view, &params);
            let scan = resolve_vector_index(view, "vidx", &query).unwrap();
            let input = Row::new();
            let (_, prepared) =
                prepare_search_filters(&raw, &scan.detail, view, &input, &params).unwrap();
            scan_candidates(
                ctx,
                &scan,
                10,
                &prepared,
                Some(FilterFirstInput {
                    binding_var: &relate_names::SmallName::from_name("n"),
                    input: &input,
                }),
            )
            .unwrap()
        };

        // Build the companion at the head, then refresh it past the pin: a
        // second commit plus a head search moves the slot to ts2 > ts1.
        let _ = crate::graph::take_vector_companion_serves(LABEL);
        let _ = take_vector_filter_first_companion_scans(LABEL);
        assert_eq!(search(&ExecGraph::read(&g)).len(), 6);
        assert_eq!(take_vector_filter_first_companion_scans(LABEL), 1);
        g.begin_write().unwrap();
        g.create_node(vec![LABEL.into()], BTreeMap::new()).unwrap();
        g.commit_write();
        assert_eq!(search(&ExecGraph::read(&g)).len(), 6);

        // The pinned reader: the mask builds (the funnel serves at ts1),
        // the companion refuses, the exact filter-first arm serves.
        let _ = crate::graph::take_vector_companion_serves(LABEL);
        let _ = take_vector_filter_first_companion_scans(LABEL);
        let _ = take_vector_filter_first_scans(LABEL);
        let old = ExecGraph::read_at(&g, pinned_ts);
        assert_eq!(search(&old).len(), 6, "the pinned answer is ts1's");
        assert_eq!(
            crate::graph::take_vector_companion_serves(LABEL),
            0,
            "the companion refused the stale reader"
        );
        assert_eq!(
            take_vector_filter_first_companion_scans(LABEL),
            0,
            "a mask built for a declined companion claims no engagement"
        );
        assert_eq!(
            take_vector_filter_first_scans(LABEL),
            1,
            "the exact filter-first arm served the pinned read"
        );
    }
}
