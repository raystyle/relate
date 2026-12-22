//! Filter-first vector search: an eligible filtered `SEARCH` pre-reduces the
//! candidate stream on the filter's `WITH`-declared properties before
//! scoring, fused into the exact scan's one pool pass — and the answer is
//! the score-first answer, id for id and score bit for score bit. The
//! oracles are the same statement run score-first two ways: under an
//! unrelated uncommitted write (the view declines the path) and under the
//! `test-hooks` label deny-list (the switch's in-process arm). A
//! `test-hooks` engagement count proves which path served; every test keys
//! its counter reads on its own label so concurrently running tests cannot
//! read each other's scans.

use relate::Value;
use relate_executor::{take_vector_filter_first_parallel_scans, take_vector_filter_first_scans};

use crate::common;

const DIM: usize = 8;

/// The query coordinates, held once so the inline spelling and the `$param`
/// binding cannot drift.
const QUERY: [f64; DIM] = [1.0, 0.5, 0.0, 0.25, 0.75, 0.2, 0.6, 0.4];

/// The one store every test here searches: a `NONE`-quantized exact index
/// over `count` carriers of `label` (no companion path can answer), each
/// carrying `id`, `userId` (100 users), `createdAt` (a uniform datetime
/// over one year), `tag` (a ten-value domain, absent every 97th node) and
/// the `emb` vector.
fn store_at(label: &str, count: i64) -> relate::Connection {
    let mut c = common::fixtures::connection();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) \
         WITH [n.userId, n.createdAt, n.tag] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}}}"
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, {}) AS i CREATE (:{label} {{id: i, userId: i % 100, \
         createdAt: datetime('2024-01-01T00:00:00Z') + duration({{days: i % 365}}), \
         tag: CASE WHEN i % 97 = 0 THEN null ELSE 't' + toString(i % 10) END, \
         emb: vector([toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25, \
         toFloat(i % 7) / 6.0, 0.2, toFloat(i % 11) / 10.0, 0.4], {DIM}, FLOAT32)}})",
        count - 1
    ))
    .unwrap();
    c
}

/// The one filtered SEARCH statement skeleton over a test's own label.
fn search(label: &str, filter: &str, limit: i64) -> String {
    format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} \
         FOR $q WHERE {filter} LIMIT {limit}) SCORE AS s RETURN n.id AS id, s"
    )
}

fn query_params() -> std::collections::BTreeMap<String, Value> {
    common::values::params(&[("q", common::values::floats(&QUERY))])
}

/// The score-first answer through the deny-list override: the label pinned
/// to the score-first arm for one run, then restored.
fn denied_answer(
    c: &mut relate::Connection,
    label: &str,
    statement: &str,
    p: &std::collections::BTreeMap<String, Value>,
) -> Vec<(i64, u64)> {
    let _denied = common::deny_list::DeniedLabels::new(&[label]);
    common::vector::answer(c, statement, p)
}

/// One differential step: the filter-first run must engage the pre-filter
/// and answer exactly what both score-first oracles answer — the deny-list
/// arm and the uncommitted-write arm.
fn assert_filter_first(
    c: &mut relate::Connection,
    label: &str,
    statement: &str,
    p: &std::collections::BTreeMap<String, Value>,
) -> Vec<(i64, u64)> {
    let denied = denied_answer(c, label, statement, p);
    let declined = common::vector::declined_answer(c, statement, p);
    assert_eq!(denied, declined, "the two score-first oracles: {statement}");
    let _ = take_vector_filter_first_scans(label);
    let got = common::vector::answer(c, statement, p);
    assert!(
        take_vector_filter_first_scans(label) > 0,
        "filter-first must engage: {statement}"
    );
    assert_eq!(
        got, denied,
        "ids, score bits and tie order must match score-first: {statement}"
    );
    got
}

/// One decline assertion: the shape must not engage filter-first and must
/// still answer what the score-first oracle answers.
fn assert_declined(
    c: &mut relate::Connection,
    label: &str,
    statement: &str,
    p: &std::collections::BTreeMap<String, Value>,
) {
    let _ = take_vector_filter_first_scans(label);
    let got = common::vector::answer(c, statement, p);
    assert_eq!(
        take_vector_filter_first_scans(label),
        0,
        "filter-first must decline: {statement}"
    );
    let denied = denied_answer(c, label, statement, p);
    assert_eq!(
        got, denied,
        "the declined answer stays correct: {statement}"
    );
}

/// The admitted filter kinds answer bit-identically to score-first and all
/// engage the pre-filter: equality, `IN`, a bounded datetime range, string
/// equality and range, equality plus range over two properties, existence,
/// and an int-versus-float equality.
#[test]
fn the_admitted_filter_kinds_match_score_first_bit_for_bit() {
    let label = "FfKindsDoc";
    let mut c = store_at(label, 2_000);
    let base = query_params();
    let cases: Vec<(String, std::collections::BTreeMap<String, Value>)> = vec![
        ("n.userId = $u".into(), {
            let mut p = base.clone();
            p.insert("u".into(), Value::Int(7));
            p
        }),
        ("n.userId IN $us".into(), {
            let mut p = base.clone();
            p.insert(
                "us".into(),
                Value::List(vec![Value::Int(3), Value::Int(41)].into()),
            );
            p
        }),
        (
            "n.createdAt >= datetime('2024-03-01T00:00:00Z') \
             AND n.createdAt < datetime('2024-06-01T00:00:00Z')"
                .into(),
            base.clone(),
        ),
        ("n.tag = 't5'".into(), base.clone()),
        ("n.tag IN ['t1', 't2', 't9']".into(), base.clone()),
        (
            "n.userId = $u AND n.createdAt >= datetime('2024-05-01T00:00:00Z')".into(),
            {
                let mut p = base.clone();
                p.insert("u".into(), Value::Int(12));
                p
            },
        ),
        ("n.tag IS NOT NULL".into(), base.clone()),
        ("n.tag IS NULL".into(), base.clone()),
        ("n.tag >= 't3' AND n.tag < 't7'".into(), base.clone()),
        // Int property, float literal: the numeric comparison is the
        // canonical binary's on both paths.
        ("n.userId = 7.0".into(), base.clone()),
    ];
    for (filter, p) in cases {
        assert_filter_first(&mut c, label, &search(label, &filter, 10), &p);
    }
}

/// The spelling perturbations of one filtered search — literal right-hand
/// side, `$param` binding, reversed operand order, and an AND of two
/// properties — all engage the pre-filter and answer identically.
#[test]
fn spelling_perturbations_engage_and_agree() {
    let label = "FfPerturbDoc";
    let mut c = store_at(label, 2_000);
    let base = query_params();
    let spellings = [
        "n.userId = 7",
        "n.userId = $u",
        "$u = n.userId",
        "n.userId = $u AND n.tag = 't3'",
    ];
    let mut p = base.clone();
    p.insert("u".into(), Value::Int(7));
    let mut reference: Option<Vec<(i64, u64)>> = None;
    for filter in spellings {
        let got = assert_filter_first(&mut c, label, &search(label, filter, 10), &p);
        // The two-property spelling narrows the window; only the
        // single-predicate spellings share one answer.
        if filter != "n.userId = $u AND n.tag = 't3'" {
            match &reference {
                None => reference = Some(got),
                Some(want) => assert_eq!(&got, want, "perturbation: {filter}"),
            }
        }
    }
}

/// The decline shapes: the identity filters (entity-set and id-set `IN`),
/// a right-hand side reading another row's variable, a pre-bound binding
/// variable, a multi-label index, and a relationship index all stay
/// score-first — and answer correctly.
#[test]
fn the_ineligible_shapes_decline_to_score_first() {
    let label = "FfDeclineDoc";
    let mut c = store_at(label, 500);
    let base = query_params();

    // Entity-set filter: `n IN $entities`.
    let entities = c
        .query(&format!(
            "MATCH (n:{label}) WHERE n.userId = 5 RETURN n LIMIT 3"
        ))
        .unwrap()
        .rows
        .into_iter()
        .map(|row| row[0].clone())
        .collect::<Vec<_>>();
    let mut p = base.clone();
    p.insert("entities".into(), Value::List(entities.into()));
    assert_declined(&mut c, label, &search(label, "n IN $entities", 10), &p);

    // Id-set filter: `id(n) IN $ids`.
    let mut p = base.clone();
    p.insert(
        "ids".into(),
        Value::List(vec![Value::Int(0), Value::Int(100)].into()),
    );
    assert_declined(&mut c, label, &search(label, "id(n) IN $ids", 10), &p);

    // A right-hand side reading another row's variable is folded into the
    // prepared value at the search's one preparation, so the pre-filter
    // engages and answers the per-row score-first answer.
    let per_row = format!(
        "MATCH (q:{label} {{id: 0}}) MATCH (n:{label}) \
         SEARCH n IN (VECTOR INDEX idx_{label} FOR $q \
         WHERE n.userId >= q.userId LIMIT 10) SCORE AS s RETURN n.id AS id, s"
    );
    assert_filter_first(&mut c, label, &per_row, &base);

    // A pre-bound binding variable is a membership question, not a ranking:
    // the second MATCH re-matches the bound `n`, so the SEARCH's input row
    // already carries it.
    assert_declined(
        &mut c,
        label,
        &format!(
            "MATCH (n:{label}) WITH n LIMIT 5 MATCH (n) \
             SEARCH n IN (VECTOR INDEX idx_{label} FOR $q \
             WHERE n.userId = 5 LIMIT 10) SCORE AS s RETURN n.id AS id, s"
        ),
        &base,
    );

    // A multi-label index carries no single-label population.
    c.query(
        "CREATE VECTOR INDEX idx_FfMulti FOR (n:FfMultiA|FfMultiB) ON (n.emb) \
         WITH [n.userId] OPTIONS {indexConfig: {`vector.dimensions`: 8, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}",
    )
    .unwrap();
    c.query(
        "CREATE (:FfMultiA {id: 1, userId: 1, emb: [1.0, 0.0, 0.5, 0.25, 0.75, 0.2, 0.6, 0.4]}), \
         (:FfMultiB {id: 2, userId: 2, emb: [0.0, 1.0, 0.5, 0.25, 0.75, 0.2, 0.6, 0.4]})",
    )
    .unwrap();
    assert_declined(
        &mut c,
        "FfMultiA,FfMultiB",
        "MATCH (n:FfMultiA|FfMultiB) SEARCH n IN (VECTOR INDEX idx_FfMulti \
         FOR $q WHERE n.userId = 1 LIMIT 10) SCORE AS s RETURN n.id AS id, s",
        &base,
    );

    // A relationship index has no node pre-filter.
    c.query(
        "CREATE VECTOR INDEX idx_FfRel FOR ()-[r:FFREL]->() ON (r.emb) WITH [r.userId] \
         OPTIONS {indexConfig: {`vector.dimensions`: 8, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}",
    )
    .unwrap();
    c.query(
        "CREATE (:A)-[:FFREL {userId: 1, emb: [1.0, 0.0, 0.5, 0.25, 0.75, 0.2, 0.6, 0.4]}]->(:B), \
         (:A)-[:FFREL {userId: 2, emb: [0.0, 1.0, 0.5, 0.25, 0.75, 0.2, 0.6, 0.4]}]->(:B)",
    )
    .unwrap();
    assert_declined(
        &mut c,
        "FFREL",
        "MATCH ()-[r:FFREL]->() SEARCH r IN (VECTOR INDEX idx_FfRel \
         FOR $q WHERE r.userId = 1 LIMIT 10) SCORE AS s RETURN r.userId AS id, s",
        &base,
    );
}

/// Pending writes in the view decline to the overlay-correct score-first
/// path: inside a write transaction the pre-filter never engages, and the
/// answer is the committed answer.
#[test]
fn pending_writes_decline_to_score_first() {
    let label = "FfPendingDoc";
    let mut c = store_at(label, 500);
    let mut p = query_params();
    p.insert("u".into(), Value::Int(9));
    let statement = search(label, "n.userId = $u", 10);
    let committed = common::vector::answer(&mut c, &statement, &p);
    let _ = take_vector_filter_first_scans(label);
    c.begin().unwrap();
    c.query("CREATE (:FfPendingScratch)").unwrap();
    let in_tx = common::vector::answer(&mut c, &statement, &p);
    assert_eq!(
        take_vector_filter_first_scans(label),
        0,
        "a view with pending writes never engages filter-first"
    );
    c.rollback().unwrap();
    assert_eq!(in_tx, committed, "the overlay path answers the same rows");
}

/// The window edges: an empty subset answers empty (engaged — the postings
/// serve an empty id list), a subset smaller than the limit keeps exactly
/// the subset, and `LIMIT 0` keeps nothing and never scans.
#[test]
fn the_window_edges_agree() {
    let label = "FfEdgeDoc";
    let mut c = store_at(label, 500);
    let base = query_params();

    // Empty subset: no userId 1000.
    let mut p = base.clone();
    p.insert("u".into(), Value::Int(1000));
    let got = assert_filter_first(&mut c, label, &search(label, "n.userId = $u", 10), &p);
    assert!(got.is_empty(), "an absent filter value answers empty");

    // A subset smaller than the limit: userId 7 holds 5 of 500 rows.
    let mut p = base.clone();
    p.insert("u".into(), Value::Int(7));
    let got = assert_filter_first(&mut c, label, &search(label, "n.userId = $u", 10), &p);
    assert_eq!(got.len(), 5, "the window keeps the whole subset");

    // LIMIT 0: satisfied before any fetch, so no scan engages at all.
    let _ = take_vector_filter_first_scans(label);
    let rows = common::vector::answer(&mut c, &search(label, "n.userId = 7", 0), &base);
    assert!(rows.is_empty());
    assert_eq!(
        take_vector_filter_first_scans(label),
        0,
        "LIMIT 0 ends before any fetch"
    );
}

/// Dense ties keep the id-ascending tie order: every carrier holds the same
/// vector, so the window is a pure tie-break.
#[test]
fn dense_ties_keep_the_id_ascending_order() {
    let label = "FfTieDoc";
    let mut c = common::fixtures::connection();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) WITH [n.userId] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}}}"
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, 199) AS i CREATE (:{label} {{id: i, userId: i % 4, \
         emb: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]}})"
    ))
    .unwrap();
    let mut p = query_params();
    p.insert("u".into(), Value::Int(2));
    let got = assert_filter_first(&mut c, label, &search(label, "n.userId = $u", 10), &p);
    let ids: Vec<i64> = got.iter().map(|(id, _)| *id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "equal scores order by id ascending");
}

/// The value-type edges: a null right-hand side matches nothing, a
/// type-mismatched equality matches nothing, a NaN equality matches
/// nothing, and a named-zone datetime range (which the equality postings
/// decline, routing to the label pass) answers identically.
#[test]
fn the_value_type_edges_agree() {
    let label = "FfTypesDoc";
    let mut c = store_at(label, 500);
    let base = query_params();
    // A few carriers with a named-zone datetime.
    c.query(&format!(
        "UNWIND range(0, 9) AS i CREATE (:{label} {{id: 10_000 + i, userId: i, \
         createdAt: datetime('2024-03-31T01:30:00[Europe/Berlin]') + duration({{minutes: i}}), \
         tag: 'zoned', emb: [1.0, 0.5, 0.0, 0.25, 0.75, 0.2, 0.6, 0.4]}})"
    ))
    .unwrap();

    let mut p = base.clone();
    p.insert("u".into(), Value::Null);
    let got = assert_filter_first(&mut c, label, &search(label, "n.userId = $u", 10), &p);
    assert!(got.is_empty(), "a null equality matches nothing");

    let got = assert_filter_first(&mut c, label, &search(label, "n.userId = 'abc'", 10), &base);
    assert!(got.is_empty(), "a type-mismatched equality matches nothing");

    let mut p = base.clone();
    p.insert("u".into(), Value::Float(f64::NAN));
    let got = assert_filter_first(&mut c, label, &search(label, "n.userId = $u", 10), &p);
    assert!(got.is_empty(), "a NaN equality matches nothing");

    // The named-zone datetime range: the equality postings decline named
    // zones, so the pre-filter runs over the label stream. The window
    // [00:25Z, 00:45Z) covers the ten zoned carriers (00:30Z + i minutes)
    // and none of the main corpus's midnight-UTC rows.
    let got = assert_filter_first(
        &mut c,
        label,
        &search(
            label,
            "n.createdAt >= datetime('2024-03-31T00:25:00Z') \
             AND n.createdAt < datetime('2024-03-31T00:45:00Z')",
            20,
        ),
        &base,
    );
    assert_eq!(got.len(), 10, "the zoned range keeps its ten carriers");
}

/// The postings accelerator: with a declared RANGE index on `createdAt` the
/// funnel serves the range from it; without one the label pass serves it —
/// both answer identically, and an undeclared equality property's lazy
/// postings answer the first (cold) and second (warm) search identically.
#[test]
fn declared_and_lazy_postings_serve_identical_answers() {
    let label = "FfPostingsDoc";
    let mut c = store_at(label, 2_000);
    let base = query_params();
    let range = search(
        label,
        "n.createdAt >= datetime('2024-03-01T00:00:00Z') \
         AND n.createdAt < datetime('2024-06-01T00:00:00Z')",
        10,
    );
    // Without the RANGE index: the label pass.
    let without = assert_filter_first(&mut c, label, &range, &base);
    c.query(&format!(
        "CREATE RANGE INDEX idx_{label}_created FOR (n:{label}) ON (n.createdAt)"
    ))
    .unwrap();
    // With the RANGE index: the funnel serves the range seek.
    let with = assert_filter_first(&mut c, label, &range, &base);
    assert_eq!(with, without, "declared postings never change the answer");

    // The lazy equality postings (no declared index on userId): the first
    // search builds the pair, the second is served warm; both engage and
    // answer the score-first answer.
    let mut p = base.clone();
    p.insert("u".into(), Value::Int(21));
    let equality = search(label, "n.userId = $u", 10);
    let cold = assert_filter_first(&mut c, label, &equality, &p);
    let warm = assert_filter_first(&mut c, label, &equality, &p);
    assert_eq!(cold, warm, "the warm serve repeats the cold build's answer");
}

/// Writes between searches are visible to both paths: a carrier added after
/// the first search enters the second search's window.
#[test]
fn writes_between_searches_are_visible() {
    let label = "FfWritesDoc";
    let mut c = store_at(label, 500);
    let mut p = query_params();
    p.insert("u".into(), Value::Int(42));
    let statement = search(label, "n.userId = $u", 500);
    let before = assert_filter_first(&mut c, label, &statement, &p);
    c.query(&format!(
        "CREATE (:{label} {{id: 90_000, userId: 42, tag: 't1', \
         createdAt: datetime('2024-02-01T00:00:00Z'), \
         emb: [1.0, 0.5, 0.0, 0.25, 0.75, 0.2, 0.6, 0.4]}})"
    ))
    .unwrap();
    let after = assert_filter_first(&mut c, label, &statement, &p);
    assert_eq!(
        after.len(),
        before.len() + 1,
        "the committed write joins the population"
    );
    assert!(
        after.iter().any(|(id, _)| *id == 90_000),
        "the new carrier is in the window"
    );
}

/// The error contract is unchanged: a filter property outside the index's
/// `WITH [...]` set is the wrong-property rejection on both paths.
#[test]
fn a_property_outside_the_with_set_is_rejected() {
    let label = "FfWrongDoc";
    let mut c = store_at(label, 100);
    let error = c
        .query_with_params(&search(label, "n.id = 1", 10), query_params())
        .expect_err("a property outside WITH is rejected");
    assert!(
        error
            .to_string()
            .contains("WrongPropertyForVectorSearchFilter"),
        "expected the wrong-property rejection, got {error}"
    );
}

/// The pool arm: a label-pass pre-filter over a population that clears the
/// work threshold runs on the morsel pool and answers the serial arm's
/// answer exactly. The serial oracle is the same statement under an
/// uncommitted write, which declines the whole path; the pool-arm counter
/// proves the morsels drove it where this machine can engage the pool at
/// all (a single configured thread is the documented serial fallback).
#[test]
fn a_large_label_pass_runs_on_the_pool() {
    let label = "FfPoolDoc";
    let mut c = store_at(label, 5_000);
    let base = query_params();
    // A datetime range with no declared RANGE index: the label stream.
    let statement = search(
        label,
        "n.createdAt >= datetime('2024-03-01T00:00:00Z') \
         AND n.createdAt < datetime('2024-09-01T00:00:00Z')",
        10,
    );
    let _ = take_vector_filter_first_parallel_scans(label);
    let got = assert_filter_first(&mut c, label, &statement, &base);
    assert_eq!(got.len(), 10);
    if relate_core::resolve_query_threads() > 1 {
        assert!(
            take_vector_filter_first_parallel_scans(label) > 0,
            "a 5,000-row label pass must engage the morsel pool"
        );
    }
}

/// The guard serializes denied sections: eight threads each hold a denial
/// for a moment, and no two are ever inside at once. Without the lock the
/// occupancy counter exceeds one.
#[test]
fn denied_sections_never_overlap() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static INSIDE: AtomicUsize = AtomicUsize::new(0);
    static MAX_INSIDE: AtomicUsize = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for t in 0..8 {
            s.spawn(move || {
                for _ in 0..20 {
                    let _denied =
                        common::deny_list::DeniedLabels::new(&[&format!("overlap_probe_{t}")]);
                    let now = INSIDE.fetch_add(1, Ordering::SeqCst) + 1;
                    MAX_INSIDE.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_micros(200));
                    INSIDE.fetch_sub(1, Ordering::SeqCst);
                }
            });
        }
    });
    assert_eq!(MAX_INSIDE.load(Ordering::SeqCst), 1);
}
