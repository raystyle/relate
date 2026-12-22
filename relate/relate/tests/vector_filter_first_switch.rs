//! The filter-first exact vector scan (ADR-0892) is **on by default**: a
//! filtered SEARCH over a `NONE`-quantized index engages the pre-filter
//! (the `test-hooks` engagement count proves it) and answers the
//! score-first oracle bit for bit. The diagnostic switch
//! `RELATE_VECTOR_FILTER_FIRST=off` sends it back to score-first.
//!
//! This file is its own test binary: the switch is process-wide and read
//! per search, so a merged file would race every sibling filtered search
//! in the shared `integration` binary — a reason no text scan can see.

mod common;

use std::collections::BTreeMap;

use relate::{Connection, Database};
use relate_executor::take_vector_filter_first_scans;

const LABEL: &str = "FfSwitchDoc";
const OFF_LABEL: &str = "FfSwitchOffDoc";

/// The switch is process-wide; the shared env seam holds it (and
/// serializes the tests) for each test's span.
fn unset_switch() -> common::env_seam::EnvSeamWindow {
    common::env_seam::EnvSeamWindow::clear("RELATE_VECTOR_FILTER_FIRST")
}

fn switch_off() -> common::env_seam::EnvSeamWindow {
    common::env_seam::EnvSeamWindow::pin(&[("RELATE_VECTOR_FILTER_FIRST", "off")])
}

/// The fixture store: a `NONE`-quantized exact index (no companion path)
/// over 200 carriers with a ten-valued `userId`.
fn store(label: &str) -> Connection {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) WITH [n.userId] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: 4, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}}}"
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, 199) AS i CREATE (:{label} {{id: i, userId: i % 10, \
         emb: [toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25]}})"
    ))
    .unwrap();
    c
}

fn filtered_search(label: &str) -> String {
    format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} \
         FOR [1.0, 0.5, 0.0, 0.25] WHERE n.userId = 3 LIMIT 5) SCORE AS s RETURN n.id AS id, s"
    )
}

#[test]
fn a_filtered_search_is_filter_first_by_default() {
    let _switch = unset_switch();
    let mut c = store(LABEL);
    let statement = filtered_search(LABEL);
    let params = BTreeMap::new();

    let _ = take_vector_filter_first_scans(LABEL);
    let got = common::vector::answer(&mut c, &statement, &params);
    assert!(
        take_vector_filter_first_scans(LABEL) > 0,
        "the pre-filter engaged by default"
    );
    let oracle = common::vector::declined_answer(&mut c, &statement, &params);
    assert_eq!(
        got, oracle,
        "ids, score bits and tie order match score-first"
    );
    assert_eq!(got.len(), 5);
}

#[test]
fn the_off_switch_restores_score_first() {
    let _switch = switch_off();
    let mut c = store(OFF_LABEL);
    let statement = filtered_search(OFF_LABEL);
    let params = BTreeMap::new();

    let _ = take_vector_filter_first_scans(OFF_LABEL);
    let got = common::vector::answer(&mut c, &statement, &params);
    assert_eq!(
        take_vector_filter_first_scans(OFF_LABEL),
        0,
        "the off switch keeps every filtered search score-first"
    );
    let oracle = common::vector::declined_answer(&mut c, &statement, &params);
    assert_eq!(got, oracle, "the off arm answers the same rows");
    assert_eq!(got.len(), 5);
}

/// The one SEARCH operator's details of an explained plan.
fn search_details(c: &mut Connection, statement: &str) -> String {
    let result = c.query(statement).unwrap();
    common::plan::find_node_where(common::plan::plan(&result), |n| {
        n.details.contains(", SEARCH")
    })
    .expect("the plan carries a SEARCH operator")
    .details
    .clone()
}

/// ADR-0894: the EXPLAIN marker states static eligibility, so it follows
/// the switch — on (the default), the eligible filtered search carries
/// `filter-first: eligible`; off, the same shape carries no marker. The
/// PROFILE counter's off arm reports the decline beside the exact sweep.
#[test]
fn the_switch_governs_the_marker_and_the_engagement_counter() {
    let explain = |label: &str| {
        format!(
            "EXPLAIN MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} \
             FOR [1.0, 0.5, 0.0, 0.25] WHERE n.userId = 3 LIMIT 5) SCORE AS s \
             RETURN n.id AS id, s"
        )
    };

    let _switch = unset_switch();
    let mut c = store("FfSwitchMarkDoc");
    assert!(
        search_details(&mut c, &explain("FfSwitchMarkDoc")).contains("filter-first: eligible"),
        "the default-on switch marks the eligible shape"
    );
    let result = c
        .query(&format!("PROFILE {}", filtered_search("FfSwitchMarkDoc")))
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&result).filter_first,
        1,
        "the default-on switch engages"
    );
    drop(c);

    let _switch = switch_off();
    let mut c = store("FfSwitchMarkOffDoc");
    assert!(
        !search_details(&mut c, &explain("FfSwitchMarkOffDoc")).contains("filter-first: eligible"),
        "the off switch carries no marker"
    );
    let result = c
        .query(&format!(
            "PROFILE {}",
            filtered_search("FfSwitchMarkOffDoc")
        ))
        .unwrap();
    assert_eq!(
        common::plan::vector_scans(&result),
        relate::VectorScanCounters {
            value_scan: 1,
            ..Default::default()
        },
        "the off switch reports the decline beside the exact sweep"
    );
}
