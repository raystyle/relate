//! LABS-805: the hop/neighbor-walk counters are PROFILE-only aggregates
//! — the walk engines tally per edge into a `WalkTallies` and flush once
//! per run, and the flush lands only while a PROFILE clause arm runs —
//! so a plain statement pays no per-edge counter work and moves no
//! counter. (Test builds default the arm flag to on, so the counters'
//! other unit tests keep asserting totals on plain statements; these
//! tests disarm explicitly to pin the production gate.)

use relate_core::Value;

use super::test_support::{build, exec_cypher, profiled};
use super::{arm_store_profiling, disarm_store_profiling, take_hop_expands, take_neighbor_walks};

/// Re-arms the store-read counters on drop, panics included: under a
/// serialized run the tests share one thread, and a failing assert must
/// not leave the flag disarmed for the tests after it.
struct Rearm;

impl Drop for Rearm {
    fn drop(&mut self) {
        arm_store_profiling();
    }
}

/// A two-hop count over a three-node chain — the LABS-780 fold's shape,
/// the hot path the per-edge TLS bump taxed.
const TWO_HOP_COUNT: &str = "MATCH (a:N)-[:E]->(b:N)-[:E]->(c:N) RETURN count(*) AS n";

#[test]
fn non_profile_runs_never_bump_the_walk_counters() {
    let built = build(&[&["N"], &["N"], &["N"]], &[(0, 1, "E"), (1, 2, "E")]);
    disarm_store_profiling();
    // Re-arm on every exit, panics included: under a serialized run the
    // tests share one thread, and a failing assert must not leave the
    // flag disarmed for the tests after this one.
    let _rearm = Rearm;
    let _ = take_hop_expands();
    let _ = take_neighbor_walks();
    let r = exec_cypher(&built.graph, TWO_HOP_COUNT);
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    assert_eq!(
        take_hop_expands(),
        0,
        "a disarmed (non-PROFILE) run moves no hop counter"
    );
    assert_eq!(
        take_neighbor_walks(),
        0,
        "a disarmed (non-PROFILE) run moves no walk counter"
    );
}

/// The metric tick's save/restore (LABS-805, the rust-review round): a
/// PROFILEd statement restores the arm flag it found rather than
/// disarming unconditionally — a pre-armed thread (the test builds'
/// default) stays armed after a profiled run, a pre-disarmed thread
/// stays disarmed, so one profiled statement never flips the shared
/// serial test thread's state.
#[test]
fn profiled_statement_restores_the_prior_arm_state() {
    let built = build(&[&["N"], &["N"], &["N"]], &[(0, 1, "E"), (1, 2, "E")]);
    // Pre-armed (the test-build default): the profiled run counts while
    // armed, and the flag is still armed after it — a following plain
    // statement tallies as before.
    let _ = take_neighbor_walks();
    let records = profiled(&built.graph, TWO_HOP_COUNT);
    assert!(!records.is_empty(), "the profiled run reported its clauses");
    assert!(
        take_neighbor_walks() > 0,
        "armed: the profiled walk counted its rels"
    );
    let _ = take_neighbor_walks();
    exec_cypher(&built.graph, TWO_HOP_COUNT);
    assert!(
        take_neighbor_walks() > 0,
        "still armed after the profiled run: the plain run tallies"
    );
    // Pre-disarmed: the profiled run arms and counts, and the drop
    // restores the disarmed state — a following plain statement moves
    // nothing.
    disarm_store_profiling();
    let _rearm = Rearm;
    let _ = take_neighbor_walks();
    let records = profiled(&built.graph, TWO_HOP_COUNT);
    assert!(!records.is_empty(), "the profiled run reported its clauses");
    assert!(
        take_neighbor_walks() > 0,
        "the profiled run armed its own arm and counted"
    );
    let _ = take_neighbor_walks();
    exec_cypher(&built.graph, TWO_HOP_COUNT);
    assert_eq!(
        take_neighbor_walks(),
        0,
        "disarmed state restored after the profiled run"
    );
}

#[test]
fn armed_runs_tally_the_same_totals_the_per_edge_bumps_did() {
    let built = build(&[&["N"], &["N"], &["N"]], &[(0, 1, "E"), (1, 2, "E")]);
    let _ = take_hop_expands();
    let _ = take_neighbor_walks();
    let r = exec_cypher(&built.graph, TWO_HOP_COUNT);
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    // The two-hop degree-product pass (ADR-0739) checks each middle `N`
    // candidate's typed degree in O(1): node 0 has in-degree 0 (1),
    // node 1 has in-degree 1 and out-degree 1 (2), node 2 has in-degree 1
    // and out-degree 0 (2) — five degree lookups in total.
    assert_eq!(
        take_neighbor_walks(),
        5,
        "the degree-product pass performed five degree lookups"
    );
}

/// ADR-0897 §9: the COMBINE and fulltext-scan facts are PROFILE-only like
/// the walk counters — a disarmed (non-PROFILE) statement never computes
/// a scan's facts (the closure is not called), appends no source record
/// and no fused figure, and opens no path guard, so the production fetch
/// path pays one flag read per scan and per source.
#[test]
fn non_profile_runs_never_record_combine_or_fulltext_facts() {
    use crate::metrics::{CombineSourceRecord, CombineSourceScan, FulltextScanCounters};

    disarm_store_profiling();
    let _rearm = Rearm;
    let _ = super::take_combine_profile();
    let before = super::fulltext_scan_counters();

    super::count_fulltext_scan(|| panic!("a disarmed run never computes the scan's facts"));
    super::note_combine_source(CombineSourceRecord {
        path: vec![0],
        index: Some("ft".into()),
        candidates: 3,
        scan: CombineSourceScan::Fulltext(FulltextScanCounters {
            docs_scored: 3,
            ..Default::default()
        }),
    });
    super::note_combine_fused(3, 96);
    assert!(
        super::combine_path_guard(0).is_none(),
        "a disarmed run opens no path scope"
    );

    assert_eq!(super::fulltext_scan_counters(), before);
    let drained = super::take_combine_profile();
    assert!(!drained.ran(), "{drained:?}");
    assert_eq!((drained.fused_entries, drained.fused_bytes), (0, 0));
}
