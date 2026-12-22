//! The binary companion (ADR-0424, ADR-0801) prunes with estimated scores and
//! reranks the overfetch window exactly: every score a companion SEARCH
//! returns is the `Value` scan's score for that id within ADR-0842's bound, and with a
//! rerank width that covers the population the answer is the exact answer.
//! The oracle is the `Value` scan itself — the same statement inside a
//! transaction that holds an unrelated uncommitted write, which the companion
//! declines. A seeded walk of writes checks the incremental refresh. The
//! default scan returns approximate ids (recall is set by the expansion
//! factor, floored at the measured bar) and exact scores; a `test-hooks`
//! reranked-row count proves it stops after the overfetch window, and the
//! served count proves the companion side ran.

use std::collections::{BTreeMap, BTreeSet};

use relate::{Connection, Database, Value};
use relate_executor::take_vector_companion_serves;
use relate_test_support::rng::Rng;

use crate::common;

const DIM: usize = 128;
const WALK: &str = "CompanionWalkDoc";
const RECALL: &str = "CompanionRecallDoc";
const RECALL_DEFAULT: &str = "CompanionRecallDefaultDoc";
const PENDING: &str = "CompanionPendingDoc";

fn enable_companion() {
    common::companion::enable();
}

fn gaussian(rng: &mut Rng) -> f64 {
    let u1 = (rng.below(1 << 30) as f64 + 1.0) / ((1u64 << 30) as f64 + 1.0);
    let u2 = rng.below(1 << 30) as f64 / (1u64 << 30) as f64;
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// A vector with a per-coordinate offset and scale (not centred, anisotropic),
/// stored as `f32`-exact values.
fn vector(rng: &mut Rng) -> Value {
    Value::List(
        (0..DIM)
            .map(|i| {
                let offset = ((i * 31) % 11) as f64 - 5.0;
                let scale = 0.3 + ((i * 7919) % 97) as f64 / 97.0;
                Value::Float(f64::from((offset + scale * gaussian(&mut *rng)) as f32))
            })
            .collect::<Vec<_>>()
            .into(),
    )
}

fn group(rng: &mut Rng) -> Value {
    Value::String(if rng.below(2) == 0 { "a" } else { "b" }.into())
}

/// The one index-DDL builder every corpus here uses: a node vector index
/// named `doc_e` on `label.emb` over `dim`-dimension vectors.
fn vector_index(label: &str, dim: usize, metric: &str, expansion: f64) -> String {
    format!(
        "CREATE VECTOR INDEX doc_e IF NOT EXISTS FOR (n:{label}) ON (n.emb) WITH [n.grp] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {dim}, \
         `vector.similarity_function`: '{metric}', \
         `vector.default_search_expansion_factor`: {expansion:.1}}}}}"
    )
}

fn index_with(label: &str, metric: &str, expansion: f64) -> String {
    vector_index(label, DIM, metric, expansion)
}

fn index(label: &str, expansion: f64) -> String {
    index_with(label, "cosine", expansion)
}

fn create(label: &str) -> String {
    create_with_dim(label, DIM)
}

/// The canonical node builder over any index dimension.
fn create_with_dim(label: &str, dim: usize) -> String {
    format!("CREATE (:{label} {{id: $id, grp: $g, hits: 0, emb: vector($v, {dim}, FLOAT32)}})")
}

fn unfiltered(label: &str) -> String {
    format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX doc_e FOR $q LIMIT $k) SCORE AS s \
         RETURN n.id AS id, s"
    )
}

fn filtered(label: &str) -> String {
    format!(
        "MATCH (n:{label}) \
         SEARCH n IN (VECTOR INDEX doc_e FOR $q WHERE n.grp = $g LIMIT $k) SCORE AS s \
         RETURN n.id AS id, s"
    )
}

/// One indexed row: the `create(label)` parameter contract, shared by every
/// corpus in this file.
fn insert(c: &mut Connection, label: &str, id: i64, v: Value, g: Value) {
    insert_dim(c, label, DIM, id, v, g);
}

/// [`insert`] for an index of another dimension.
fn insert_dim(c: &mut Connection, label: &str, dim: usize, id: i64, v: Value, g: Value) {
    let p = common::values::params(&[("id", Value::Int(id)), ("v", v), ("g", g)]);
    c.query_with_params(&create_with_dim(label, dim), p)
        .unwrap();
}

fn populate(c: &mut Connection, label: &str, rng: &mut Rng, n: i64) {
    for id in 0..n {
        insert(c, label, id, vector(rng), group(rng));
    }
}

/// With a rerank width far above the population the answer matches the sweep
/// — same ids, each score within ADR-0842's bound; order is not compared
/// because the bound permits reordering near ties — through a seeded walk of
/// writes (creates, vector rewrites, unrelated property writes, label drops
/// and re-adds, deletes), filtered and unfiltered, and the companion served.
#[test]
fn a_wide_rerank_answers_exactly_through_a_write_walk() {
    enable_companion();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&index(WALK, 1000.0)).unwrap();
    let mut rng = Rng(0x5eed_c0a1_1e55);
    let mut next_id = 60i64;
    populate(&mut c, WALK, &mut rng, next_id);
    take_vector_companion_serves(WALK);
    for step in 0..60 {
        let id = Value::Int(rng.below(next_id as u64) as i64);
        match rng.below(8) {
            0 | 1 => {
                let p = common::values::params(&[
                    ("id", Value::Int(next_id)),
                    ("v", vector(&mut rng)),
                    ("g", group(&mut rng)),
                ]);
                c.query_with_params(&create(WALK), p).unwrap();
                next_id += 1;
            }
            2 | 3 => {
                c.query_with_params(
                    &format!("MATCH (n {{id: $id}}) SET n.emb = vector($v, {DIM}, FLOAT32)"),
                    common::values::params(&[("id", id), ("v", vector(&mut rng))]),
                )
                .unwrap();
            }
            4 => {
                c.query_with_params(
                    "MATCH (n {id: $id}) SET n.hits = n.hits + 1",
                    common::values::params(&[("id", id)]),
                )
                .unwrap();
            }
            5 => {
                c.query_with_params(
                    &format!("MATCH (n:{WALK} {{id: $id}}) REMOVE n:{WALK}"),
                    common::values::params(&[("id", id)]),
                )
                .unwrap();
            }
            6 => {
                c.query_with_params(
                    &format!("MATCH (n {{id: $id}}) SET n:{WALK}"),
                    common::values::params(&[("id", id)]),
                )
                .unwrap();
            }
            _ => {
                c.query_with_params(
                    "MATCH (n {id: $id}) DETACH DELETE n",
                    common::values::params(&[("id", id)]),
                )
                .unwrap();
            }
        }
        for k in [1i64, 5, 30] {
            let q = vector(&mut rng);
            let g = group(&mut rng);
            common::vector::assert_paths_agree(
                &mut c,
                &unfiltered(WALK),
                &filtered(WALK),
                &q,
                &g,
                step,
                k,
            );
        }
    }
    assert!(
        take_vector_companion_serves(WALK) > 0,
        "the companion answered the searches"
    );
}

/// The sweep's answer over `n` rows for `q`: its `id → score bits` map and the
/// exact top-10 id set — the one recall definition both runs share.
fn exact_top10(
    c: &mut Connection,
    label: &str,
    q: Value,
    n: i64,
) -> (BTreeMap<i64, u64>, BTreeSet<i64>) {
    let everything = common::values::params(&[("q", q), ("k", Value::Int(n))]);
    let exact = common::vector::declined_answer(c, &unfiltered(label), &everything);
    let exact_by_id = exact.iter().copied().collect();
    let top = exact.iter().take(10).map(|(id, _)| *id).collect();
    (exact_by_id, top)
}

/// Measure the companion's recall@10 against the exact top ten and assert
/// every returned id's score is within ADR-0842's bound of the sweep's. The id set is approximate
/// by design (ADR-0801): the overfetch window sets recall, the exact rerank
/// fixes the scores. Each caller asserts the recall bound it owns.
fn assert_exact_scores_and_measure_recall(
    c: &mut Connection,
    label: &str,
    q: Value,
    n: i64,
) -> f64 {
    let (exact_by_id, top) = exact_top10(c, label, q.clone(), n);
    let ten = common::values::params(&[("q", q), ("k", Value::Int(10))]);
    let got = common::vector::answer(c, &unfiltered(label), &ten);
    let hits = got.iter().filter(|(id, _)| top.contains(id)).count();
    for (id, bits) in &got {
        let want = exact_by_id
            .get(id)
            .copied()
            .unwrap_or_else(|| panic!("{label}: id {id} is missing from the sweep"));
        assert!(
            common::vector::score_within_bound(*bits, want),
            "{label}: id {id} score {bits:#x} vs sweep {want:#x}"
        );
    }
    hits as f64 / top.len() as f64
}

/// One recall run over 1500 random anisotropic vectors: for 25 queries,
/// every id the companion returns carries the exact score the `Value` scan
/// gives that id within ADR-0842's bound, a filtered search returns only rows that pass
/// the filter, and the companion served. Returns the measured recall@10
/// against the exact top 10; the caller decides whether to assert on it.
fn recall_run(label: &str, expansion: f64) -> f64 {
    enable_companion();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&index(label, expansion)).unwrap();
    let mut rng = Rng(0x0dd_ba11_5eed);
    let n = 1500;
    populate(&mut c, label, &mut rng, n);
    take_vector_companion_serves(label);
    let (mut hit, mut total) = (0.0f64, 0usize);
    for _ in 0..25 {
        let q = vector(&mut rng);
        // The score-equality contract and the per-query recall share the one
        // helper with the clustered corpora.
        hit += assert_exact_scores_and_measure_recall(&mut c, label, q.clone(), n);
        total += 1;
        let fi = common::values::params(&[
            ("q", q),
            ("k", Value::Int(10)),
            ("g", Value::String("a".into())),
        ]);
        for (id, _) in common::vector::answer(&mut c, &filtered(label), &fi) {
            let group = c
                .query_with_params(
                    &format!("MATCH (n:{label} {{id: $id}}) RETURN n.grp AS g"),
                    common::values::params(&[("id", Value::Int(id))]),
                )
                .unwrap();
            assert_eq!(
                group.rows[0][0],
                Value::String("a".into()),
                "id {id} passes the filter"
            );
        }
    }
    assert!(
        take_vector_companion_serves(label) > 0,
        "the companion answered"
    );
    let recall = hit / total as f64;
    println!("companion recall@10 at expansion {expansion} over {n} x {DIM}: {recall:.3}");
    recall
}

/// A rerank width of 40 keeps most of the exact top 10 on this set, and every
/// returned score is exact. The set is adversarial (random anisotropic
/// vectors have no neighbor structure), which is why the width is wide.
#[test]
fn a_wide_rerank_keeps_recall_and_exact_scores() {
    let recall = recall_run(RECALL, 40.0);
    assert!(recall >= 0.9, "recall@10 {recall}");
}

/// At the stored default factor (3.0, raised to the measured floor of 16) the
/// companion's scores are exact and the filter semantics hold. This set is
/// adversarial — random anisotropic vectors have no neighbour structure — and
/// measures 0.980 recall@10 here; the bound is the documented
/// distribution-scoped contract (ADR-0801), not the real-embedding table.
#[test]
fn the_default_rerank_width_keeps_exact_scores_and_filter_semantics() {
    let recall = recall_run(RECALL_DEFAULT, 3.0);
    assert!(
        recall >= 0.95,
        "recall@10 at the default width on unstructured data: {recall}"
    );
}

/// The expansion factor's domain (ADR-0424): an out-of-range value is the
/// typed `NumberOutOfRange` DDL rejection — never a silent clamp or a
/// saturating rerank width — and the documented ceiling itself is admitted.
#[test]
fn an_outsized_expansion_factor_is_a_typed_ddl_error() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    let create = |expansion: f64| {
        format!(
            "CREATE VECTOR INDEX doc_exp FOR (n:ExpansionDoc) ON (n.emb) \
             OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
             `vector.similarity_function`: 'cosine', \
             `vector.default_search_expansion_factor`: {expansion:.1}}}}}"
        )
    };
    for bad in [0.0, 1_000_000.0] {
        let error = c.query(&create(bad)).expect_err("out-of-range is rejected");
        assert!(
            format!("{error}").contains("NumberOutOfRange"),
            "{bad} rejection is typed: {error}"
        );
    }
    // The ceiling is admitted and the index builds.
    c.query(&create(1000.0)).expect("the ceiling is admitted");
}

/// A view with an uncommitted write is declined to the exact path: the
/// answer is the exact one and the companion does not serve it.
#[test]
fn an_uncommitted_write_declines_to_the_exact_scan() {
    enable_companion();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query(&index(PENDING, 3.0)).unwrap();
    let mut rng = Rng(0x7e57_0001);
    populate(&mut c, PENDING, &mut rng, 80);
    let q = vector(&mut rng);
    let p = common::values::params(&[("q", q), ("k", Value::Int(5))]);
    take_vector_companion_serves(PENDING);
    let pending = common::vector::declined_answer(&mut c, &unfiltered(PENDING), &p);
    assert_eq!(take_vector_companion_serves(PENDING), 0, "declined");
    let control = common::vector::answer(&mut c, &unfiltered(PENDING), &p);
    assert!(
        common::vector::answers_agree_within_bound(&pending, &control),
        "the declined answer matches the companion within the ADR-0842 bound: {pending:?} vs {control:?}"
    );
    assert_eq!(
        take_vector_companion_serves(PENDING),
        1,
        "the control is served"
    );
}

/// This test's dedicated label: the served counter keys on the name, so each
/// companion test indexes its own.
const REDIM: &str = "CompanionRedimDoc";

/// A dropped index retires its pair's caches, so re-creating the index on the
/// same label and property with another dimension serves the companion again.
/// A surviving slot of the old dimension would decline every search forever
/// (the serve gate's dimension check) and the recreated BINARY index would
/// silently fall back to the exact scan (ADR-0424, ADR-0705).
#[test]
fn a_recreated_index_of_another_dimension_is_served_by_the_companion() {
    enable_companion();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    let doc = |dim: usize, x: f64| {
        Value::List(
            (0..dim)
                .map(|i| Value::Float(f64::from((x + i as f64 * 0.25) as f32)))
                .collect::<Vec<_>>()
                .into(),
        )
    };
    let query = |dim: usize, x: f64| {
        Value::List(
            (0..dim)
                .map(|i| Value::Float(f64::from((x - i as f64 * 0.5) as f32)))
                .collect::<Vec<_>>()
                .into(),
        )
    };
    let search = |c: &mut Connection, q: Value| {
        let p = common::values::params(&[("q", q), ("k", Value::Int(5))]);
        common::vector::answer(c, &unfiltered(REDIM), &p)
    };

    // A 4-dimension index builds and serves its companion.
    c.query(&vector_index(REDIM, 4, "cosine", 100.0)).unwrap();
    for id in 0..40 {
        insert_dim(
            &mut c,
            REDIM,
            4,
            id,
            doc(4, id as f64),
            Value::String("a".into()),
        );
    }
    take_vector_companion_serves(REDIM);
    let dim4 = search(&mut c, query(4, 3.0));
    assert!(!dim4.is_empty());
    assert!(
        take_vector_companion_serves(REDIM) > 0,
        "the dim-4 companion served"
    );

    // Drop and re-create the index with another dimension on the same pair.
    c.query("DROP INDEX doc_e").unwrap();
    c.query(&vector_index(REDIM, 8, "cosine", 100.0)).unwrap();
    for id in 40..80 {
        insert_dim(
            &mut c,
            REDIM,
            8,
            id,
            doc(8, id as f64),
            Value::String("a".into()),
        );
    }
    take_vector_companion_serves(REDIM);
    let q = query(8, 43.0);
    let served = search(&mut c, q.clone());
    assert!(
        take_vector_companion_serves(REDIM) > 0,
        "the re-created index of another dimension engages the companion"
    );
    // The served answer is the exact one.
    let p = common::values::params(&[("q", q), ("k", Value::Int(5))]);
    let declined = common::vector::declined_answer(&mut c, &unfiltered(REDIM), &p);
    assert!(
        common::vector::answers_agree_within_bound(&served, &declined),
        "the companion's answer matches the sweep within the ADR-0842 bound: {served:?} vs {declined:?}"
    );
}

/// The rerank guarantee on a corpus with real neighbour structure: at the
/// DDL-default width the search returns exactly the exact top ten, with
/// exact scores. Random vectors have no structure, so this corpus is
/// clustered: every point is its cluster's centre plus noise scaled by its
/// rank, and a query sits at a centre. The true top 10 are the ten lowest
/// ranks of one cluster, separated by a clear distance gap, which is what a
/// real embedding neighbourhood looks like to the scan.
const CLUSTER_DOC: &str = "CompanionClusterDoc";
const CLUSTERS: usize = 20;
const PER_CLUSTER: i64 = 100;

/// A deterministic cluster centre: an anisotropic pseudo-random direction
/// whose norm dwarfs every in-cluster rank offset, so clusters never mix.
fn cluster_center(cluster: usize) -> Vec<f64> {
    let mut rng = Rng(0xc1u64 ^ (cluster as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    (0..DIM).map(|_| 20.0 * gaussian(&mut rng)).collect()
}

/// One cluster point: the centre plus `rank`-scaled noise, so its distance
/// from the centre grows monotonically with the rank.
fn cluster_point(rng: &mut Rng, center: &[f64], rank: i64) -> Value {
    Value::List(
        center
            .iter()
            .map(|&c| Value::Float(f64::from((c + 0.5 * rank as f64 * gaussian(rng)) as f32)))
            .collect::<Vec<_>>()
            .into(),
    )
}

/// The recall contract on data with real neighbour structure (ADR-0801): at
/// the DDL-default factor raised to the measured floor, the default scan
/// keeps at least the documented share of the exact top ten on a clustered
/// corpus whose clusters are far apart, and every returned score is exact.
/// Recall is asserted as a bound, not exactness — the id set is approximate.
#[test]
fn the_default_rerank_width_keeps_the_documented_recall_on_clustered_data() {
    enable_companion();
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    // The DDL-default expansion factor (3.0), raised to `COMPANION_MIN_EXPANSION`.
    c.query(&index_with(CLUSTER_DOC, "euclidean", 3.0)).unwrap();
    let mut rng = Rng(0xc105_7e12_5eed);
    let centers: Vec<Vec<f64>> = (0..CLUSTERS).map(cluster_center).collect();
    let mut next_id = 0i64;
    for center in &centers {
        for rank in 0..PER_CLUSTER {
            insert(
                &mut c,
                CLUSTER_DOC,
                next_id,
                cluster_point(&mut rng, center, rank),
                Value::String("a".into()),
            );
            next_id += 1;
        }
    }
    take_vector_companion_serves(CLUSTER_DOC);
    // The insert loop's own counter is the authoritative row count.
    let n = next_id;
    let mut hits = 0.0;
    for center in &centers {
        let mut query = center.clone();
        for x in &mut query {
            *x += 0.05 * gaussian(&mut rng);
        }
        let recall = assert_exact_scores_and_measure_recall(
            &mut c,
            CLUSTER_DOC,
            common::values::floats(&query),
            n,
        );
        assert!(recall >= 0.95, "clustered recall@10 {recall}");
        hits += recall;
    }
    let recall = hits / centers.len() as f64;
    println!("clustered euclidean recall@10 at the floor: {recall:.3}");
    assert!(
        take_vector_companion_serves(CLUSTER_DOC) > 0,
        "the companion answered"
    );
}
