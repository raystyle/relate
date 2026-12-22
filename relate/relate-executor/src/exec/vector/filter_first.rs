//! The filter-first vector scan's engagement policy: which filtered
//! searches pre-reduce their candidate stream on the search filter before
//! scoring. Two arms share the one eligibility gate, the one synthesized
//! candidate ask and the one prepared pre-filter: the exact scan
//! (ADR-0892), whose fused pre-filter + score pool drive lives beside the
//! exact scan's other arms in [`super::exact_pool`], and the binary
//! companion (ADR-0893), whose survivor mask gates stage 1's popcount
//! sweep in [`super::rerank`]. This module owns the gate, the ask, both
//! measured engagement bounds, and the companion arm's mask build and
//! engagement counter.

use relate_core::Result;
use relate_ir::{LabelExpr, NodePattern, SearchFilterPred};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::eval::ValueScope;
use crate::exec::candidates::TopWindow;
use crate::exec::join::semi_mask::SemiMask;
use crate::exec::morsel_zero_hop_kit::ZeroHopScan;
use crate::exec::search_filters::{search_filter_conjuncts, PreparedSearchFilter};
use crate::pattern_walk::{node_candidate_stream_streaming, CandidateStream};
use crate::row::Row;

use super::{exact_pool, VectorScan};

/// The raw facts one filter-first engagement decision reads, threaded from
/// the SEARCH clause beside the prepared filters: the binding variable the
/// synthesized conjuncts name, and the driving input row (its bindings
/// decide both the pre-bound decline and the compile scope).
pub(crate) struct FilterFirstInput<'a> {
    pub(crate) binding_var: &'a SmallName,
    pub(crate) input: &'a Row,
}

/// The measured per-row costs of the engagement bound (ADR-0892 §6), in units of one multiply-accumulate: reading and
/// bytecode-evaluating one filter property (`FILTER_ROW_COST`), and
/// reading one vector property (`VECTOR_READ_COST`); the scoring cost per
/// row is the index's dimension itself. Measured on the 100,000 × 64
/// reference store, serial arm: the f=1 label pass costs ≈ 31 ns/row over
/// the unfiltered scan's ≈ 70 ns/row, i.e. `c_f ≈ 0.44·(c_v + d)` at
/// d = 64 — `c_f = 32`, `c_v = 8` reproduce it, and `f*` rises with the
/// dimension (0.69 at 64, 0.97 at 1024).
const FILTER_ROW_COST: f64 = 32.0;
const VECTOR_READ_COST: f64 = 8.0;

/// The break-even retained fraction `f* = (c_v + d) / (c_f + c_v + d)`: a
/// postings-served candidate list of `n` ids engages filter-first only
/// while `n ≤ f* · N`, because past that fraction scoring the whole label
/// directly is cheaper than filtering first.
fn retained_fraction_bound(dim: usize) -> f64 {
    let d = dim as f64;
    (VECTOR_READ_COST + d) / (FILTER_ROW_COST + VECTOR_READ_COST + d)
}

/// The eligibility gate (ADR-0892 §6) — a pure shape predicate, so its
/// truth table never depends on the ambient environment: a single-label
/// node index carrying at least one filter, the binding variable unbound
/// in the input row (a pre-bound row is a single-entity membership
/// question, not a ranking), no pending writes in the view (the
/// overlay-correct score-first path is the only one that sees uncommitted
/// state), and every prepared filter reconstructible as a property
/// conjunct ([`search_filter_conjuncts`] declines the identity filters).
/// The engine switch is consulted once at the call boundary in [`run`],
/// not here. `None` is always the score-first decline, never an error.
fn eligible_ask<'a>(
    ctx: ExecCtx<'_>,
    scan: &'a VectorScan<'_>,
    input: &FilterFirstInput<'_>,
    filters: &[PreparedSearchFilter<'_>],
) -> Option<FilterFirstAsk<'a>> {
    let [label] = scan.detail.labels.as_slice() else {
        return None;
    };
    if scan.detail.entity_kind() != relate_model::EntityKind::Node
        || filters.is_empty()
        || input.input.get_name(input.binding_var).is_some()
        || !ctx.graph.has_no_pending_writes()
    {
        return None;
    }
    let conjuncts = search_filter_conjuncts(input.binding_var, filters)?;
    Some(FilterFirstAsk {
        label,
        pattern: NodePattern {
            variable: Some(input.binding_var.clone()),
            labels: vec![relate_names::unresolved(SmallName::from_name(label))],
            label_expr: LabelExpr::conjunction_of([SmallName::from_name(label)]),
            properties: None,
            prop_keys: Vec::new(),
            where_clause: None,
            force_scan: false,
        },
        conjuncts,
    })
}

enum ScanPolicy {
    Engage,
    Decline,
}

fn stream_engages(
    ctx: ExecCtx<'_>,
    stream: &CandidateStream,
    label: &str,
    bound: f64,
    policy: ScanPolicy,
) -> bool {
    match stream {
        CandidateStream::Ids(ids) => {
            let population = ctx.graph.base().label_count(label) as f64;
            (ids.len() as f64) <= bound * population
        }
        CandidateStream::AllNodes
        | CandidateStream::IdRange(_)
        | CandidateStream::LabelIdRange { .. }
        | CandidateStream::LabelUnion(_) => matches!(policy, ScanPolicy::Engage),
    }
}

/// The engagement bound: a postings-served id list engages while its
/// length stays under `f* · N` (`N` the O(1) label count); a label-stream
/// fallback (an index-less range) always engages — its worst case adds one
/// filter-property read per row while any selectivity below 1 wins, and
/// the asymmetry forbids declining it.
fn engages(ctx: ExecCtx<'_>, stream: &CandidateStream, label: &str, dim: usize) -> bool {
    stream_engages(
        ctx,
        stream,
        label,
        retained_fraction_bound(dim),
        ScanPolicy::Engage,
    )
}

/// The one candidate ask the stream and the pre-filter share: the index's
/// single label, the synthesized pattern over it, and the reconstructed
/// conjuncts — built once so the funnel's stream and the compiled
/// pre-filter can never read different halves of the ask.
struct FilterFirstAsk<'a> {
    label: &'a str,
    pattern: NodePattern,
    conjuncts: Vec<relate_ir::Expr>,
}

/// The one preparation both filter-first arms share: the funnel's stream
/// for the ask (the streaming tail keeps an unserved conjunct's label pass
/// distinguishable from a seek-served id list — only the list's length is
/// a selectivity estimate an engagement bound may read) and the compiled
/// pre-filter over the same ask, so the stream and the pre-filter can
/// never read different halves of it. Every conjunct bound is the prepared
/// filter's once-evaluated value, so the entering row changes nothing the
/// bytecode reads; the compile scope is stated anyway so the general
/// per-node fallback, were it ever taken, evaluates against the same row
/// the preparation read.
fn prepare_ask<'a>(
    ctx: ExecCtx<'_>,
    ask: &'a FilterFirstAsk<'a>,
    input: &FilterFirstInput<'a>,
) -> Result<(CandidateStream, ZeroHopScan<'a>)> {
    let stream = node_candidate_stream_streaming(
        ctx.graph,
        &ask.pattern,
        input.input,
        ctx.params,
        &ask.conjuncts,
    )?;
    let prefilter = ZeroHopScan::compile_in_scope(
        &ask.pattern,
        Some(input.binding_var),
        input.input,
        &ask.conjuncts,
        ValueScope::of_consts(input.input),
    );
    Ok((stream, prefilter))
}

/// The one prologue both filter-first arms open with (ADR-0892 §1: one
/// pre-filter policy): the engine switch (and the test-hooks deny-list),
/// consulted once at the boundary, then the pure shape gate. `None` is
/// always the score-first decline, never an error.
fn eligible_filter_first_ask<'a>(
    ctx: ExecCtx<'_>,
    scan: &'a VectorScan<'_>,
    input: &FilterFirstInput<'_>,
    filters: &[PreparedSearchFilter<'_>],
) -> Option<FilterFirstAsk<'a>> {
    if !crate::vector_config::filter_first_eligible(&scan.detail.labels) {
        return None;
    }
    eligible_ask(ctx, scan, input, filters)
}

/// The filter-first exact scan for one eligible search, or `None` — the
/// score-first decline. The candidate ask is a synthesized single-label
/// node pattern over the index's own label (the pre-filter population is
/// exactly the index population by construction) plus the reconstructed
/// conjuncts; the funnel serves it from declared RANGE pairs or the lazy
/// equality postings when one covers a conjunct, else as the label
/// stream.
pub(crate) fn run(
    ctx: ExecCtx<'_>,
    scan: &VectorScan<'_>,
    input: FilterFirstInput<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<Option<TopWindow>> {
    let Some(ask) = eligible_filter_first_ask(ctx, scan, &input, filters) else {
        return Ok(None);
    };
    let (stream, prefilter) = prepare_ask(ctx, &ask, &input)?;
    if !engages(ctx, &stream, ask.label, scan.query.dimension()) {
        return Ok(None);
    }
    exact_pool::filtered_node_window(ctx, &stream, &prefilter, scan, limit, filters).map(Some)
}

/// The plan-time half of the engagement gate (ADR-0894): whether a SEARCH
/// on `index_name` carrying `filters` may engage the pre-filter — the
/// engine switch (with the `test-hooks` deny-list folded in), a
/// single-label node vector index in the committed catalog, at least one
/// filter, and no identity filter. The raw predicate's
/// [`SearchFilterPred::is_entity_filter`] is the one classifier the
/// runtime gate's prepared `Ids` decline reads through
/// [`search_filter_conjuncts`], so the plan read and the runtime gate
/// cannot drift. The runtime declines — a pre-bound binding variable,
/// pending writes in the view, the engagement bound — stay invisible to
/// EXPLAIN: the marker this feeds states eligibility, and PROFILE's
/// `VectorScanFilterFirst` counter reports what actually served.
pub fn filter_first_plan_eligible(
    graph: &crate::graph::Graph,
    index_name: &str,
    filters: &[SearchFilterPred],
) -> bool {
    let Some(detail) = graph.index_detail(index_name) else {
        return false;
    };
    detail.kind == crate::redo::IndexKindSpec::Vector
        && detail.entity_kind() == relate_model::EntityKind::Node
        && matches!(detail.labels.as_slice(), [_])
        && !filters.is_empty()
        && filters.iter().all(|filter| !filter.is_entity_filter())
        && crate::vector_config::filter_first_eligible(&detail.labels)
}

// The filter-first COMPANION engagement count (ADR-0893): a filtered
// companion search that served its scan from a survivor mask bumps it, so
// the facade's tests pin engagement without a public wire counter. Same
// process-wide, label-keyed shape as the exact arm's counters in
// `exact_pool`.
#[cfg(any(test, feature = "test-hooks"))]
static FILTER_FIRST_COMPANION_SCANS: crate::graph::build_counter::SharedCounter =
    crate::graph::build_counter::SharedCounter::new();

/// Take the number of filtered binary-companion scans over the index
/// population named by `labels` (its labels joined by `,`) that engaged
/// the survivor mask, resetting it — the test seam behind the
/// off-by-default `test-hooks` feature.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn take_vector_filter_first_companion_scans(labels: &str) -> u64 {
    FILTER_FIRST_COMPANION_SCANS.take(labels)
}

/// Count one companion scan served from a survivor mask. Called by the
/// scan orchestration (`super`) only when the masked scan actually
/// answered, so the seam counts answers, not mask builds.
#[cfg(any(test, feature = "test-hooks"))]
pub(super) fn note_filter_first_companion_scan(labels: &[String]) {
    FILTER_FIRST_COMPANION_SCANS.bump(&labels.join(","));
}

#[cfg(not(any(test, feature = "test-hooks")))]
pub(super) fn note_filter_first_companion_scan(_labels: &[String]) {}

/// The measured per-row costs of the companion's engagement bound
/// (ADR-0893 §3), in nanoseconds: one mask bit test on the gated sweep
/// (`COMPANION_BIT_TEST_COST`), and one bit insert into the mask
/// (`COMPANION_MASK_INSERT_COST`). The popcount sweep itself costs
/// `ceil(d/64)` per row — one word per 64 dimensions at ~1 ns/word
/// (ADR-0801's 1.6 ms stage-1 pass at 100,000 x 1024 = 16 ns/row); the
/// mask build's per-served-id re-check is ADR-0892's `FILTER_ROW_COST`.
const COMPANION_BIT_TEST_COST: f64 = 1.0;
const COMPANION_MASK_INSERT_COST: f64 = 2.0;

/// The companion's break-even retained fraction (ADR-0893 §3):
/// `f*_comp = (c_b − c_t) / (c_f + c_i + c_b)` with `c_b = ceil(d/64)` the
/// popcount sweep per row. Filter-first pays the mask build
/// (`n · (c_f + c_i)`) and the gated sweep (`N · c_t + n · c_b`) against
/// score-first's `N · c_b`, so a served list of `n` ids engages while
/// `n ≤ f*_comp · N`. At d ≤ 64 the bound is 0: a one-word code costs ~the
/// bit test, so nothing engages and nothing is lost.
fn companion_retained_fraction_bound(dim: usize) -> f64 {
    let c_b = (dim as f64 / 64.0).ceil();
    (c_b - COMPANION_BIT_TEST_COST).max(0.0) / (FILTER_ROW_COST + COMPANION_MASK_INSERT_COST + c_b)
}

/// The companion arm's engagement decision (ADR-0893 §3) — the exact
/// arm's [`engages`] twin: only a served id list engages, and only while
/// its length stays under `f*_comp · N`. A label-stream fallback declines:
/// its mask build is a full label filter pass (~`FILTER_ROW_COST` per
/// row), which exceeds the saved popcount sweep until d ≈ 2048 — the
/// companion's score-first stage 1 is cheap per row, so the ADR-0892 §6
/// asymmetry that forbids declining the label stream there does not
/// exist here.
fn companion_engages(ctx: ExecCtx<'_>, stream: &CandidateStream, label: &str, dim: usize) -> bool {
    stream_engages(
        ctx,
        stream,
        label,
        companion_retained_fraction_bound(dim),
        ScanPolicy::Decline,
    )
}

/// The filter-first companion's survivor mask (ADR-0893): the exact
/// survivor set of the search filter as a one-bit-per-id `SemiMask`,
/// built from the funnel-served id list with the residual bytecode
/// re-check, or `None` — the score-first decline.
pub(crate) fn companion_mask(
    ctx: ExecCtx<'_>,
    scan: &VectorScan<'_>,
    input: &FilterFirstInput<'_>,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<Option<SemiMask>> {
    let Some(ask) = eligible_filter_first_ask(ctx, scan, input, filters) else {
        return Ok(None);
    };
    let (stream, prefilter) = prepare_ask(ctx, &ask, input)?;
    if !companion_engages(ctx, &stream, ask.label, scan.query.dimension()) {
        return Ok(None);
    }
    // The mask build: the served ids re-checked by the bytecode filter
    // through the zero-hop kit's one surviving-batch drive (served answers
    // are `Superset`, so the re-check always runs and the mask is the
    // exact survivor set), the survivors set into the bitset. The survivor
    // vector is transient scratch bounded by the served list — itself
    // bounded by the engagement bound — charged for its worst case up
    // front (ADR-0463); the mask self-charges through its own
    // `WorkspaceCharge`.
    let CandidateStream::Ids(ids) = &stream else {
        return Ok(None);
    };
    let _survivors_charge = relate_core::tokens::WorkspaceCharge::retain_with(|| {
        u64::try_from(ids.len() * std::mem::size_of::<i64>()).expect("survivor bytes fit in u64")
    })?;
    let mut survivors: Vec<i64> = Vec::new();
    prefilter.for_each_surviving_batch(
        ctx,
        crate::exec::parallel::BatchSource::Serial(&stream),
        |batch| {
            survivors.extend_from_slice(batch);
            Ok(())
        },
    )?;
    SemiMask::from_slice(&survivors).map(Some)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use relate_core::Value;
    use relate_ir::{SearchFilterPred, SearchOp};

    use super::*;
    use crate::exec::candidates::TopWindow;
    use crate::exec::search_filters::prepare_search_filters;
    use crate::exec::test_support::exec_autocommit;
    use crate::exec::vector::resolve_vector_index;
    use crate::overlay::ExecGraph;

    /// The fixture's label, engagement-counter key, and filter property:
    /// one spelling each, so the graph, the DDL and the prepared filter
    /// cannot drift.
    const LABEL: &str = "FfUnitDoc";
    const USER: &str = "userId";

    /// A deterministic corpus: `n` carriers of `LABEL` with `dim`-wide
    /// integer coordinates in `0..5` (dense score ties) and
    /// `userId = i % users`, under a `NONE`-quantized index so no companion
    /// path answers.
    fn fixture_graph_dim(n: usize, users: i64, dim: usize) -> crate::graph::Graph {
        let g = crate::graph::Graph::default();
        exec_autocommit(
            &g,
            &format!(
                "CREATE VECTOR INDEX vidx FOR (n:{LABEL}) ON (n.emb) WITH [n.{USER}] \
                 OPTIONS {{indexConfig: {{`vector.dimensions`: {dim}, \
                 `vector.quantization.type`: 'none'}}}}"
            ),
        )
        .unwrap();
        g.begin_write().unwrap();
        for i in 0..n {
            let coords: Vec<Value> = (0..dim)
                .map(|k| Value::Float(((i + k) % 5) as f64))
                .collect();
            g.create_node(
                vec![LABEL.into()],
                BTreeMap::from([
                    ("emb".into(), Value::List(coords.into())),
                    (USER.into(), Value::Int((i as i64) % users)),
                ]),
            )
            .unwrap();
        }
        g.commit_write();
        g
    }

    /// The exact arm's fixture: 8-wide coordinates.
    fn fixture_graph(n: usize, users: i64) -> crate::graph::Graph {
        fixture_graph_dim(n, users, 8)
    }

    /// The prepared `userId = $u` filter set beside its raw lowered form.
    fn equality_filters<'a>(
        raw: &'a [SearchFilterPred],
        scan: &'a VectorScan<'_>,
        graph: &ExecGraph<'_>,
        input: &Row,
        params: &BTreeMap<String, Value>,
    ) -> Vec<PreparedSearchFilter<'a>> {
        prepare_search_filters(raw, &scan.detail, graph, input, params)
            .unwrap()
            .1
    }

    fn raw_equality(user: i64) -> Vec<SearchFilterPred> {
        vec![SearchFilterPred::Comparison {
            property: USER.into(),
            op: SearchOp::Eq,
            rhs: relate_ir::Expr::RuntimeValue(Value::Int(user)),
        }]
    }

    /// A range filter no seek serves (no declared RANGE index): the
    /// pre-filter runs over the label stream — the pool-arm shape.
    fn raw_range(floor: i64) -> Vec<SearchFilterPred> {
        vec![SearchFilterPred::Comparison {
            property: USER.into(),
            op: SearchOp::Gte,
            rhs: relate_ir::Expr::RuntimeValue(Value::Int(floor)),
        }]
    }

    /// One filter-first run over the fixture: the engaged path's window.
    fn run_filter_first(
        g: &crate::graph::Graph,
        raw: &[SearchFilterPred],
        limit: usize,
    ) -> (TopWindow, u64) {
        let view = ExecGraph::read(g);
        let params = BTreeMap::new();
        let ctx = ExecCtx::of_graph(&view);
        let scan = resolve_vector_index(&view, "vidx", &[1.0; 8]).unwrap();
        let input = Row::new();
        let prepared = equality_filters(raw, &scan, &view, &input, &params);
        let _ = crate::exec::vector::take_vector_filter_first_scans(LABEL);
        let top = run(
            ctx,
            &scan,
            FilterFirstInput {
                binding_var: &SmallName::from_name("n"),
                input: &input,
            },
            limit,
            &prepared,
        )
        .unwrap()
        .expect("the eligible shape engages");
        let engaged = crate::exec::vector::take_vector_filter_first_scans(LABEL);
        (top, engaged)
    }

    /// The forced pool and the serial drive answer the same window — ids,
    /// score bits and tie order — and both bump the engagement count.
    #[test]
    fn the_pool_and_serial_arms_answer_identically() {
        let g = fixture_graph(400, 7);
        // The equality arm: a served id list (the lazy equality postings)
        // too small for the pool — the serial fallback drives it.
        let serial =
            relate_core::with_query_threads(1, || run_filter_first(&g, &raw_equality(3), 10));
        assert_eq!(serial.1, 1, "the serial arm engages filter-first");
        let forced = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
            relate_core::with_query_threads(4, || run_filter_first(&g, &raw_equality(3), 10))
        });
        assert_eq!(forced.1, 1, "the equality arm engages filter-first");
        assert_eq!(
            serial.0.into_sorted_rows(),
            forced.0.into_sorted_rows(),
            "equality: ids, score bits and tie order"
        );

        // The range arm: no declared RANGE index, so the pre-filter runs
        // over the label stream — large enough that the forced pool must
        // drive it, and the pool-arm counter proves it (the engagement
        // counter bumps on both arms and cannot).
        let range = raw_range(0);
        let serial = relate_core::with_query_threads(1, || run_filter_first(&g, &range, 10));
        let _ = crate::exec::vector::take_vector_filter_first_parallel_scans(LABEL);
        let parallel = crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
            relate_core::with_query_threads(4, || run_filter_first(&g, &range, 10))
        });
        assert_eq!(parallel.1, 1, "the pool arm engages filter-first");
        assert_eq!(
            crate::exec::vector::take_vector_filter_first_parallel_scans(LABEL),
            1,
            "the forced pool actually drove the label-stream pass"
        );
        assert_eq!(
            serial.0.into_sorted_rows(),
            parallel.0.into_sorted_rows(),
            "range: ids, score bits and tie order"
        );
    }

    /// The engagement bound: a served id list engages while `n ≤ f* · N`
    /// and declines above it; the label-stream and all-nodes arms always
    /// engage (an index-less range's selectivity is unknown and the
    /// asymmetry forbids declining it).
    #[test]
    fn the_engagement_bound_reads_only_served_lists() {
        let g = fixture_graph(400, 7);
        let view = ExecGraph::read(&g);
        let ctx = ExecCtx::of_graph(&view);
        let dim = 8;
        let bound = retained_fraction_bound(dim);
        assert!(
            (bound - (VECTOR_READ_COST + 8.0) / (FILTER_ROW_COST + VECTOR_READ_COST + 8.0)).abs()
                < 1e-12,
            "f* = (c_v + d) / (c_f + c_v + d)"
        );
        let n = (bound * 400.0).floor() as usize;
        assert!(engages(ctx, &CandidateStream::Ids(vec![0; n]), LABEL, dim));
        assert!(!engages(
            ctx,
            &CandidateStream::Ids(vec![0; n + 1]),
            LABEL,
            dim
        ));
        assert!(engages(
            ctx,
            &CandidateStream::LabelUnion(vec![LABEL.into()]),
            LABEL,
            dim
        ));
        assert!(engages(ctx, &CandidateStream::AllNodes, LABEL, dim));
    }

    /// The eligibility declines: the identity filter, a binding the input
    /// row already carries, an empty filter set, and a multi-label index
    /// all stay score-first.
    #[test]
    fn the_ineligible_shapes_decline() {
        let g = fixture_graph(50, 7);
        let view = ExecGraph::read(&g);
        let params = BTreeMap::new();
        let ctx = ExecCtx::of_graph(&view);
        let scan = resolve_vector_index(&view, "vidx", &[1.0; 8]).unwrap();
        let var = SmallName::from_name("n");
        let input = Row::new();
        let raw = raw_equality(3);
        let prepared = equality_filters(&raw, &scan, &view, &input, &params);
        let ask = FilterFirstInput {
            binding_var: &var,
            input: &input,
        };

        // The identity filter (the entity-set and id-set forms' shared
        // prepared shape) has no property conjunct.
        let ids = [PreparedSearchFilter::Ids {
            ids: std::collections::HashSet::from([1]),
        }];
        assert!(eligible_ask(ctx, &scan, &ask, &ids).is_none());

        // A pre-bound binding variable: a membership question, not a
        // ranking.
        let mut bound_row = Row::new();
        bound_row.insert("n".to_owned(), Value::Int(0));
        let ask_bound = FilterFirstInput {
            binding_var: &var,
            input: &bound_row,
        };
        assert!(eligible_ask(ctx, &scan, &ask_bound, &prepared).is_none());

        // No filters: nothing to pre-filter.
        assert!(eligible_ask(ctx, &scan, &ask, &[]).is_none());

        // A multi-label index carries no single-label population.
        let mut multi = resolve_vector_index(&view, "vidx", &[1.0; 8]).unwrap();
        multi.detail.labels.push("Other".into());
        assert!(eligible_ask(ctx, &multi, &ask, &prepared).is_none());

        // The eligible shape compiles one conjunct per filter.
        let ask = eligible_ask(ctx, &scan, &ask, &prepared).expect("eligible");
        assert_eq!(ask.conjuncts.len(), 1);
    }

    /// The companion's bound (ADR-0893 §3): `f*_comp = (c_b − c_t) /
    /// (c_f + c_i + c_b)` with `c_b = ceil(d/64)` — 0.30 at d = 1024,
    /// 0.125 at d = 384, and 0 at d ≤ 64 (a one-word code costs ~the bit
    /// test, so nothing engages).
    #[test]
    fn the_companion_bound_scales_with_the_code_width() {
        let at = |dim| companion_retained_fraction_bound(dim);
        assert!(
            (at(1024) - 15.0 / 50.0).abs() < 1e-12,
            "d=1024: {}",
            at(1024)
        );
        assert!((at(384) - 5.0 / 40.0).abs() < 1e-12, "d=384: {}", at(384));
        assert_eq!(at(64), 0.0, "a one-word code never engages");
        assert_eq!(at(8), 0.0);
        assert!(at(128) > 0.0 && at(128) < at(384), "monotone in d");
    }

    /// One companion-mask build over the fixture: the equality filter's
    /// served id list (the lazy equality postings) engages under the bound
    /// and the mask is the exact survivor set.
    fn run_companion_mask(
        g: &crate::graph::Graph,
        raw: &[SearchFilterPred],
        dim: usize,
    ) -> Option<SemiMask> {
        let view = ExecGraph::read(g);
        let params = BTreeMap::new();
        let ctx = ExecCtx::of_graph(&view);
        let query = vec![1.0; dim];
        let scan = resolve_vector_index(&view, "vidx", &query).unwrap();
        let input = Row::new();
        let prepared = equality_filters(raw, &scan, &view, &input, &params);
        companion_mask(
            ctx,
            &scan,
            &FilterFirstInput {
                binding_var: &SmallName::from_name("n"),
                input: &input,
            },
            &prepared,
        )
        .unwrap()
    }

    /// The mask holds exactly the survivors: 400 carriers, 50 users, so
    /// `userId = 3` survives the 8 ids `i % 50 == 3` (2% of 400, under the
    /// d = 128 bound of ~2.8%).
    #[test]
    fn the_companion_mask_is_the_exact_survivor_set() {
        let g = fixture_graph_dim(400, 50, 128);
        let mask = run_companion_mask(&g, &raw_equality(3), 128).expect("engages");
        for i in 0..400i64 {
            assert_eq!(
                mask.contains(i),
                i % 50 == 3,
                "id {i} survives exactly when i % 50 == 3"
            );
        }
    }

    /// The companion arm's declines: a label-stream fallback (an
    /// index-less range — the mask build would cost a full label filter
    /// pass against a cheap popcount sweep), a served list over the bound,
    /// and a narrow code (d ≤ 64, bound 0).
    #[test]
    fn the_companion_arm_declines_the_label_stream_the_unselective_and_the_narrow() {
        // The label stream never engages, however selective the range.
        let g = fixture_graph_dim(400, 50, 128);
        assert!(run_companion_mask(&g, &raw_range(300), 128).is_none());

        // 7 users: the served list is 58 ids of 400 = 14.5%, over the
        // d = 128 bound (~2.8%).
        let g = fixture_graph_dim(400, 7, 128);
        assert!(run_companion_mask(&g, &raw_equality(3), 128).is_none());

        // d = 64: the bound is 0 — a one-word code costs ~the bit test.
        let g = fixture_graph_dim(400, 50, 64);
        assert!(run_companion_mask(&g, &raw_equality(3), 64).is_none());
    }
}
