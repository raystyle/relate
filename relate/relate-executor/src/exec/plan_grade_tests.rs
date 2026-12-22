//! ADR-0687 decision 6: one execution's grade is the store reads it performed,
//! taken at statement end. The streamed read entry (`execute_part_read_streamed`,
//! ADR-0682) is reached on a route that bypasses the seeded entries entirely —
//! this test pins that its store reads are counted before the probe's reading
//! is taken (the consumer is fed inline, so no row arrives after it).

use std::collections::BTreeMap;

use super::dispatch::read_parts::streamable_part;
use super::test_support::{build, run_planned_streaming, CountingConsumer};
use super::GradeProbe;
use crate::consumer::StreamSink;

/// A streamed scan bypasses the seeded entries, yet every store read it
/// performs lands before the probe's reading is taken — never a zero reading
/// standing in for a run whose rows arrived later. The route is pinned, not
/// assumed: the fixture's shape must admit the streamed part, so a shape
/// change that stops streaming reds this test instead of quietly grading the
/// materialized fallback.
#[test]
fn a_streamed_scan_reads_the_store_before_the_reading_is_taken() {
    let built = build(&[&["User"], &["User"], &["User"]], &[]);
    let cypher = "MATCH (n:User) RETURN n.id AS id";
    let plan = relate_planner::plan(relate_front::parse_and_lower(cypher).unwrap(), &mut |_| {
        false
    })
    .unwrap();
    assert!(
        streamable_part(&plan).unwrap().is_some(),
        "the fixture must route through the streamed part this test pins"
    );
    let mut consumer = CountingConsumer::default();
    let mut sink = StreamSink::new(&mut consumer);
    let probe = GradeProbe::begin();
    run_planned_streaming(&built.graph, &plan, cypher, &BTreeMap::new(), &mut sink).unwrap();
    let reads = probe.finish();
    assert_eq!(consumer.rows, 3, "the streamed terminal fed every row");
    assert!(
        reads >= 3,
        "the scan's reads landed before the reading was taken: {reads}"
    );
}
