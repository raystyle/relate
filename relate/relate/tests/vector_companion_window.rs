//! The companion's default scan stops after the overfetch window (ADR-0801):
//! on a two-dimensional clustered corpus — where the estimator's error is
//! large and the old closing pass reranked thousands of rows — the exact
//! rerank scores exactly the window the DDL-default factor resolves to,
//! `floor x limit = 240` rows, and nothing else. The count is the
//! `test-hooks` seam around the exact rescore, so this fails on a
//! closing-sweep implementation without timing anything.
//!
//! This file is its own test binary: the reranked-row seam is process-wide
//! (a scan runs on the facade's worker thread), so a parallel test binary
//! would let sibling searches bump the count. It holds the one test that
//! reads it — the `vector_companion_default` precedent for a process-wide
//! seam.

mod common;

use relate::{Connection, Database, Value};
use relate_executor::{take_vector_companion_reranked_rows, take_vector_companion_serves};
use relate_test_support::corpus::{clustered, gaussian};
use relate_test_support::rng::Rng;

const LABEL: &str = "CompanionWindowDoc";
const INDEX: &str = "doc_e";
const DIM: usize = 2;

/// The DDL default factor (3.0) is below every measured floor; the scan must
/// raise it to `COMPANION_MIN_EXPANSION`, not use 3.0.
fn index(expansion: f64) -> String {
    format!(
        "CREATE VECTOR INDEX {INDEX} FOR (n:{LABEL}) ON (n.emb) \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
         `vector.similarity_function`: 'cosine', \
         `vector.default_search_expansion_factor`: {expansion:.1}}}}}"
    )
}

fn insert(c: &mut Connection, id: i64, v: Value) {
    let p = common::values::params(&[("id", Value::Int(id)), ("v", v)]);
    c.query_with_params(
        &format!("CREATE (:{LABEL} {{id: $id, emb: vector($v, {DIM}, FLOAT32)}})"),
        p,
    )
    .unwrap();
}

fn search(c: &mut Connection, q: Value) -> Vec<(i64, u64)> {
    common::vector::answer(
        c,
        &format!(
            "MATCH (n:{LABEL}) SEARCH n IN (VECTOR INDEX {INDEX} FOR $q LIMIT 10) \
             SCORE AS s RETURN n.id AS id, s"
        ),
        &common::values::params(&[("q", q)]),
    )
}

#[test]
fn the_default_scan_rescores_only_the_overfetch_window() {
    // Only this binary's test searches, so the process-wide seam is its own.
    let _switch = common::env_seam::EnvSeamWindow::clear("RELATE_VECTOR_COMPANION");
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&index(3.0)).unwrap();
    let seed = 0x0dd_ba11_a6b1;
    let mut rng = Rng(seed);
    let rows: Vec<Vec<f64>> = clustered(1000, DIM, 20, seed, 20.0, 0.001)
        .into_iter()
        .map(|row| row.into_iter().map(f64::from).collect())
        .collect();
    for (id, v) in rows.iter().enumerate() {
        insert(&mut c, id as i64, common::values::floats(v));
    }
    take_vector_companion_serves(LABEL);
    take_vector_companion_reranked_rows();
    let query: Vec<f64> = rows[17]
        .iter()
        .map(|&x| x + 0.05 * gaussian(&mut rng))
        .collect();
    let got = search(&mut c, common::values::floats(&query));
    assert_eq!(got.len(), 10);
    assert!(
        take_vector_companion_serves(LABEL) > 0,
        "the companion answered"
    );
    // 24 (the measured floor) x 10 (LIMIT), all coded rows being codable.
    assert_eq!(
        take_vector_companion_reranked_rows(),
        240,
        "only the overfetch window was exactly rescored"
    );
}
