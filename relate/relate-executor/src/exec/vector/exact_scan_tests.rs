//! The exact vector scan's serial-vs-parallel differential (ADR-0879): the
//! morsel pool's merged top-k must equal the serial scan's answer bit for
//! bit, the work gate must keep a small population serial, an empty or
//! oversized-window population must agree, and cancellation must stop both
//! modes without a partial answer.

use relate_test_support::rng::Rng;

use super::*;

/// The differential test's fixture label: also its engagement-counter key,
/// so the graph label and the seam key cannot drift.
const PAR_LABEL: &str = "ParDoc";
/// The small-population test's label and engagement key.
const SMALL_LABEL: &str = "DocSmall";
/// The fixture's filterable property: the fixture write and the prepared
/// filter must name the same key.
const GRP: &str = "grp";

/// Create the fixture's `NONE`-quantized vector index `vidx` on `target`
/// (`(n:Label) ON (n.emb)` or `()-[r:TYPE]-() ON (r.emb)`), pinning `dim` in
/// DDL so empty-population queries validate against the same width.
fn exact_vector_index(g: &crate::graph::Graph, target: &str, dim: usize) {
    use crate::exec::test_support::exec_autocommit;
    exec_autocommit(
        g,
        &format!(
            "CREATE VECTOR INDEX vidx FOR {target} \
             OPTIONS {{indexConfig: {{`vector.dimensions`: {dim}, \
             `vector.quantization.type`: 'none'}}}}"
        ),
    )
    .unwrap();
}

/// A deterministic exact-scan corpus: `n` nodes labelled `label` with
/// `dim`-wide integer coordinates in `0..5` (repeated values force score
/// ties) and a two-valued `grp`, under a `NONE`-quantized index so every
/// search takes the exact `Value` scan and never the companion
/// (ADR-0879). Each test uses its own label, which is also the
/// parallel-engagement counter's key — concurrently running tests cannot
/// read each other's scans.
fn exact_scan_graph(label: &str, n: usize, dim: usize, seed: u64) -> crate::graph::Graph {
    let g = crate::graph::Graph::default();
    exact_vector_index(&g, &format!("(n:{label}) ON (n.emb)"), dim);
    g.begin_write().unwrap();
    let mut rng = Rng(seed);
    for i in 0..n {
        let coords: Vec<Value> = (0..dim)
            .map(|_| Value::Float(rng.below(5) as f64))
            .collect();
        g.create_node(
            vec![label.into()],
            BTreeMap::from([
                ("emb".into(), Value::List(coords.into())),
                (GRP.into(), Value::Int((i % 2) as i64)),
            ]),
        )
        .unwrap();
    }
    g.commit_write();
    g
}

/// One exact scan over the fixture: the scan pipeline with the cancellation
/// mode as an argument, so the differential, the oversized-window and the
/// cancellation cases share one construction.
fn run_scan(
    g: &crate::graph::Graph,
    cancel: Option<&relate_core::CancelToken>,
    query: &[f64],
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<Vec<(Value, f64)>> {
    let view = ExecGraph::read(g).with_cancel(cancel);
    let ctx = ExecCtx::of_graph(&view);
    let scan = resolve_vector_index(&view, "vidx", query)?;
    scan_candidates(ctx, &scan, limit, filters, None)
}

/// One exact scan's `(id, score-bits)` answer in answer order, run under
/// the caller's thread context.
fn scan_answer(
    g: &crate::graph::Graph,
    query: &[f64],
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
) -> Vec<(i64, u64)> {
    run_scan(g, None, query, limit, filters)
        .unwrap()
        .into_iter()
        .map(|(value, score)| match value {
            Value::Node(node) => (node.id, score.to_bits()),
            other => panic!("a vector SEARCH materializes nodes, got {other:?}"),
        })
        .collect()
}

/// The forced pool: the work-unit threshold dropped and four configured
/// threads, so a small fixture spans several morsels and workers.
fn forced_parallel<R>(f: impl FnOnce() -> R) -> R {
    crate::exec::parallel_budget::with_min_parallel_work_units(1, || {
        relate_core::with_query_threads(4, f)
    })
}

/// ADR-0879: the morsel pool's merged top-k equals the serial scan's
/// answer exactly — same ids, same `f32`-exact score bits, same order
/// under the total `(score desc, id asc)` comparator — across many query
/// seeds, limits (one larger than the population included), and the
/// unfiltered and filtered gates. Ties are dense: coordinates are drawn
/// from five integers, so a random query vector ties many rows.
#[test]
fn the_parallel_exact_scan_matches_the_serial_scan() {
    use relate_ir::SearchOp;

    let dim = 8;
    let g = exact_scan_graph(PAR_LABEL, 400, dim, 0x5eed_cafe_f00d_bee5);
    let none: Vec<PreparedSearchFilter<'_>> = Vec::new();
    let grp_one = [PreparedSearchFilter::Comparison {
        property: GRP,
        op: SearchOp::Eq,
        rhs: Value::Int(1),
    }];
    let mut rng = Rng(0xabcd_1234_9eff_0042);
    let mut engaged = 0u32;
    for trial in 0..40 {
        let query: Vec<f64> = (0..dim).map(|_| rng.below(5) as f64).collect();
        for limit in [1usize, 5, 50, 1_000] {
            for filters in [&none[..], &grp_one[..]] {
                let serial =
                    relate_core::with_query_threads(1, || scan_answer(&g, &query, limit, filters));
                // Reset, force the pool, and record whether it engaged.
                let _ = take_vector_parallel_scans(PAR_LABEL);
                let parallel = forced_parallel(|| scan_answer(&g, &query, limit, filters));
                if take_vector_parallel_scans(PAR_LABEL) > 0 {
                    engaged += 1;
                }
                assert_eq!(
                    serial,
                    parallel,
                    "trial={trial} limit={limit} filters={}",
                    filters.len()
                );
            }
        }
    }
    assert!(engaged > 0, "the forced pool must engage on this fixture");

    // The filter names the same property the fixture writes: at a window
    // larger than the population the filtered answer is the odd-id half and
    // a proper subset of the unfiltered answer, and a value no carrier holds
    // yields nothing. A mistyped property could not satisfy all three.
    let query = [1.0; 8];
    let unfiltered = scan_answer(&g, &query, 1_000, &[]);
    let filtered = scan_answer(&g, &query, 1_000, &grp_one);
    assert_eq!(unfiltered.len(), 400, "the window keeps every carrier");
    assert_eq!(filtered.len(), 200, "grp = 1 holds the odd-id half");
    let all: std::collections::BTreeSet<i64> = unfiltered.iter().map(|(id, _)| *id).collect();
    assert!(filtered.iter().all(|(id, _)| all.contains(id)));
    let grp_five = [PreparedSearchFilter::Comparison {
        property: GRP,
        op: SearchOp::Eq,
        rhs: Value::Int(5),
    }];
    assert!(scan_answer(&g, &query, 10, &grp_five).is_empty());
}

/// ADR-0879: the work gate is volume- and dimension-based, so a small
/// population stays on the serial loop even with four threads configured
/// and does not start the pool. Twenty candidates cost
/// `20 × (8 + 8) = 320` work units, far below the 50,000-unit threshold.
#[test]
fn a_small_population_stays_serial_however_many_threads_are_configured() {
    let g = exact_scan_graph(SMALL_LABEL, 20, 8, 7);
    let _ = take_vector_parallel_scans(SMALL_LABEL);
    let rows = relate_core::with_query_threads(4, || scan_answer(&g, &[1.0; 8], 10, &[]));
    assert_eq!(rows.len(), 10, "the serial scan still answers");
    assert_eq!(
        take_vector_parallel_scans(SMALL_LABEL),
        0,
        "the work threshold keeps a small population serial"
    );
}

/// ADR-0879: an empty population answers empty serially and on the forced
/// pool — the pool declines an empty or one-id population, and neither mode
/// invents a row.
#[test]
fn an_empty_population_agrees_serially_and_in_parallel() {
    let query = [1.0, 0.0, 0.0, 0.0];
    let empty = exact_scan_graph("DocEmpty", 0, 4, 1);
    assert!(scan_answer(&empty, &query, 5, &[]).is_empty());
    assert!(forced_parallel(|| scan_answer(&empty, &query, 5, &[])).is_empty());
}

/// ADR-0879: a limit larger than the population retains every carrier, and
/// the serial and forced-pool answers are identical.
#[test]
fn an_oversized_limit_agrees_serially_and_in_parallel() {
    let query = [1.0, 0.0, 0.0, 0.0];
    let g = exact_scan_graph("DocOver", 20, 4, 2);
    let serial = relate_core::with_query_threads(1, || scan_answer(&g, &query, 1_000, &[]));
    let parallel = forced_parallel(|| scan_answer(&g, &query, 1_000, &[]));
    assert_eq!(serial.len(), 20, "an oversized window retains every node");
    assert_eq!(serial, parallel);
}

/// ADR-0879: a cancelled statement stops the exact scan — the serial
/// twin at its sampled per-row tick, the pool at its first morsel's
/// cancellation poll — and never returns a partial answer. The population
/// exceeds the cancellation sample window so the serial run observes the
/// token.
#[test]
fn a_cancelled_exact_scan_stops_serially_and_in_parallel() {
    use relate_core::CancelToken;

    let g = exact_scan_graph("DocCancel", 1_200, 4, 3);
    let token = CancelToken::new();
    token.cancel();
    let scan_cancellable =
        || run_scan(&g, Some(&token), &[1.0, 0.0, 0.0, 0.0], 5, &[]).unwrap_err();
    assert_eq!(scan_cancellable(), relate_core::Error::cancelled());
    assert_eq!(
        forced_parallel(scan_cancellable),
        relate_core::Error::cancelled()
    );
}

/// Build a deterministic relationship exact-scan fixture with `non_matching`
/// `:OTHER` relationships followed by `matching` relationships of `rel_type`
/// carrying 4-d embeddings.
fn exact_rel_scan_graph(
    rel_type: &str,
    non_matching: usize,
    matching: usize,
    seed: u64,
) -> crate::graph::Graph {
    let g = crate::graph::Graph::default();
    exact_vector_index(&g, &format!("()-[r:{rel_type}]-() ON (r.emb)"), 4);
    g.begin_write().unwrap();
    let a = g.create_node(vec![], BTreeMap::new()).unwrap();
    let b = g.create_node(vec![], BTreeMap::new()).unwrap();
    for _ in 0..non_matching {
        g.create_rel(a, b, "OTHER".into(), BTreeMap::new()).unwrap();
    }
    let mut rng = Rng(seed);
    for _ in 0..matching {
        let coords: Vec<Value> = (0..4).map(|_| Value::Float(rng.below(5) as f64)).collect();
        g.create_rel(
            a,
            b,
            rel_type.into(),
            BTreeMap::from([("emb".into(), Value::List(coords.into()))]),
        )
        .unwrap();
    }
    g.commit_write();
    g
}

/// REL8-3581: the relationship exact scan streams bounded id chunks and polls
/// cancellation at each chunk boundary rather than collecting the full
/// relationship population before the first cancel check.
#[test]
fn a_cancelled_relationship_exact_scan_stops_before_scanning_the_population() {
    use relate_core::CancelToken;

    use crate::exec::candidates::for_each_relationship_population;
    use crate::graph::DEFAULT_SCAN_CHUNK;

    let matching = DEFAULT_SCAN_CHUNK * 2;
    let g = exact_rel_scan_graph("REL_VEC", DEFAULT_SCAN_CHUNK, matching, 7);
    let query = [1.0, 0.0, 0.0, 0.0];

    // Uncancelled baseline returns the requested top-k relationships.
    let hits = run_scan(&g, None, &query, 5, &[]).unwrap();
    assert_eq!(hits.len(), 5);
    assert!(hits
        .iter()
        .all(|(v, _)| matches!(v, Value::Relationship(_))));

    // Pre-cancelled relationship exact scan returns Cancelled.
    let pre_cancelled = CancelToken::new();
    pre_cancelled.cancel();
    assert_eq!(
        run_scan(&g, Some(&pre_cancelled), &query, 5, &[]).unwrap_err(),
        relate_core::Error::cancelled()
    );

    // Pre-cancelled streaming population aborts at the first chunk boundary
    // before reading any candidate, even when leading relationships have a
    // non-matching type.
    let view = ExecGraph::read(&g).with_cancel(Some(&pre_cancelled));
    let scan = resolve_vector_index(&view, "vidx", &query).unwrap();
    let mut matched = 0usize;
    let err = for_each_relationship_population(&view, &scan.detail, |_id, _props| {
        matched += 1;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err, relate_core::Error::cancelled());
    assert_eq!(matched, 0, "must abort before reading any candidate");

    // Mid-scan cancellation (triggered on the first matching relationship in
    // chunk 1) stops at the next DEFAULT_SCAN_CHUNK boundary without scanning
    // the second chunk of matching relationships.
    let mid_cancel = CancelToken::new();
    let mid_view = ExecGraph::read(&g).with_cancel(Some(&mid_cancel));
    let mut mid_matched = 0usize;
    let err = for_each_relationship_population(&mid_view, &scan.detail, |_id, _props| {
        mid_matched += 1;
        if mid_matched == 1 {
            mid_cancel.cancel();
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(err, relate_core::Error::cancelled());
    assert_eq!(
        mid_matched, DEFAULT_SCAN_CHUNK,
        "must stop at the next DEFAULT_SCAN_CHUNK boundary before scanning all {matching} matches"
    );
}
