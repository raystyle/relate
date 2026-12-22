//! An exact vector `SEARCH` restricted by an identity filter (`id(n) IN
//! $ids`, `n IN $nodes`) scores only the allowlist's live members of the
//! indexed label, not the whole label — and answers what the unrestricted
//! scan answers, id for id and score bit for score bit. The oracle is the
//! unrestricted search at a window as wide as the label, narrowed in the
//! test by the same id set; the `test-hooks` narrowing count proves which
//! scans probed the allowlist. Every test keys its counter reads on its
//! own label so concurrently running tests cannot read each other's scans.

use std::collections::{BTreeMap, HashSet};

use relate::Value;
use relate_executor::take_vector_identity_narrowed_scans;

use crate::common;

const DIM: usize = 8;
const QUERY: [f64; DIM] = [1.0, 0.5, 0.0, 0.25, 0.75, 0.2, 0.6, 0.4];

/// An exact index over `count` carriers of `label` (dense score ties: the
/// coordinates repeat with period 105) plus 40 carriers of an unrelated
/// label whose ids lie beyond the first label's.
fn store_at(label: &str, count: i64) -> relate::Connection {
    let mut c = common::fixtures::connection();
    c.query(&format!(
        "CREATE VECTOR INDEX idx_{label} FOR (n:{label}) ON (n.emb) WITH [n.userId] \
         OPTIONS {{indexConfig: {{`vector.dimensions`: {DIM}, \
         `vector.similarity_function`: 'cosine', `vector.quantization.type`: 'none'}}}}"
    ))
    .unwrap();
    let vector = "vector([toFloat(i % 5) / 4.0, 0.5, toFloat(i % 3) / 2.0, 0.25, \
                  toFloat(i % 7) / 6.0, 0.2, toFloat(i % 11) / 10.0, 0.4], 8, FLOAT32)";
    c.query(&format!(
        "UNWIND range(0, {}) AS i CREATE (:{label} {{userId: i % 10, emb: {vector}}})",
        count - 1
    ))
    .unwrap();
    c.query(&format!(
        "UNWIND range(0, 39) AS i CREATE (:{label}Other {{userId: i % 10, emb: {vector}}})"
    ))
    .unwrap();
    c
}

fn params(ids: &[i64]) -> BTreeMap<String, Value> {
    common::values::params(&[
        ("q", common::values::floats(&QUERY)),
        ("ids", common::values::ints(ids)),
    ])
}

fn restricted(label: &str, filter: &str, limit: usize) -> String {
    format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} FOR $q \
         WHERE {filter} LIMIT {limit}) SCORE AS s RETURN id(n) AS id, s"
    )
}

/// The unrestricted ranking of the whole label (`extra` is an optional
/// compound conjunct), narrowed to `allowed` and cut to `limit`.
fn oracle(
    c: &mut relate::Connection,
    label: &str,
    extra: Option<&str>,
    allowed: &[i64],
    limit: usize,
) -> Vec<(i64, u64)> {
    let filter = extra.map_or(String::new(), |e| format!("WHERE {e} "));
    let statement = format!(
        "MATCH (n:{label}) SEARCH n IN (VECTOR INDEX idx_{label} FOR $q {filter}\
         LIMIT 100000) SCORE AS s RETURN id(n) AS id, s"
    );
    let allowed: HashSet<i64> = allowed.iter().copied().collect();
    common::vector::answer(c, &statement, &params(&[]))
        .into_iter()
        .filter(|(id, _)| allowed.contains(id))
        .take(limit)
        .collect()
}

/// One differential step: the restricted search answers the oracle, and the
/// narrowing count says whether the allowlist was probed.
fn assert_narrowed(
    c: &mut relate::Connection,
    label: &str,
    ids: &[i64],
    limit: usize,
    narrowed: bool,
) -> Vec<(i64, u64)> {
    let want = oracle(c, label, None, ids, limit);
    let _ = take_vector_identity_narrowed_scans(label);
    let got = common::vector::answer(c, &restricted(label, "id(n) IN $ids", limit), &params(ids));
    assert_eq!(
        take_vector_identity_narrowed_scans(label) > 0,
        narrowed,
        "narrowing engagement for {} ids",
        ids.len()
    );
    assert_eq!(got, want, "ids, score bits and tie order for {ids:?}");
    got
}

fn doc_ids(c: &mut relate::Connection, label: &str) -> Vec<i64> {
    common::rows::run(
        c,
        &format!("MATCH (n:{label}) RETURN id(n) AS id ORDER BY id"),
    )
    .rows
    .iter()
    .map(|row| match row[0] {
        Value::Int(id) => id,
        ref other => panic!("an id is an int, got {other:?}"),
    })
    .collect()
}

#[test]
fn a_small_allowlist_is_probed_not_enumerated() {
    let label = "IaSmallDoc";
    let mut c = store_at(label, 600);
    let docs = doc_ids(&mut c, label);
    let others = doc_ids(&mut c, &format!("{label}Other"));
    // Members, a duplicate, an out-of-label id, never-assigned ids and a
    // negative id: only the live label members may be scored.
    let ids = [
        docs[3], docs[3], docs[10], docs[77], docs[500], others[0], 9_999_999, -4,
    ];
    let got = assert_narrowed(&mut c, label, &ids, 5, true);
    assert_eq!(got.len(), 4, "four distinct label members survive");
    // A window narrower than the survivors cuts them.
    let got = assert_narrowed(&mut c, label, &ids, 2, true);
    assert_eq!(got.len(), 2);
    // An empty allowlist, and one with no member of the label.
    assert!(assert_narrowed(&mut c, label, &[], 5, true).is_empty());
    assert!(assert_narrowed(&mut c, label, &[others[1], 9_999_999], 5, true).is_empty());
}

#[test]
fn deleted_ids_are_not_scored() {
    let label = "IaDeletedDoc";
    let mut c = store_at(label, 600);
    let docs = doc_ids(&mut c, label);
    common::rows::run(
        &mut c,
        &format!(
            "MATCH (n:{label}) WHERE id(n) = {} DETACH DELETE n",
            docs[10]
        ),
    );
    let ids = [docs[3], docs[10], docs[20]];
    let got = assert_narrowed(&mut c, label, &ids, 10, true);
    assert_eq!(got.len(), 2);
}

#[test]
fn a_dense_or_oversized_allowlist_scores_the_label() {
    let label = "IaDenseDoc";
    let mut c = store_at(label, 600);
    let docs = doc_ids(&mut c, label);
    // At least as many ids as the label holds: the enumeration is cheaper.
    assert_narrowed(&mut c, label, &docs, 10, false);
    // More than 256 ids, still under the population: probed.
    let wide: Vec<i64> = docs.iter().copied().step_by(2).collect();
    assert!(wide.len() > 256);
    assert_narrowed(&mut c, label, &wide, 10, true);
    // More ids than the population, mostly absent: the enumeration.
    let mut many = docs.clone();
    many.extend(10_000_000..10_000_100);
    assert_narrowed(&mut c, label, &many, 10, false);
}

#[test]
fn a_compound_filter_narrows_and_still_gates_every_conjunct() {
    let label = "IaCompoundDoc";
    let mut c = store_at(label, 600);
    let docs = doc_ids(&mut c, label);
    let ids: Vec<i64> = docs.iter().copied().step_by(7).take(40).collect();
    let want = oracle(&mut c, label, Some("n.userId = 3"), &ids, 5);
    assert!(!want.is_empty());
    let _ = take_vector_identity_narrowed_scans(label);
    let got = common::vector::answer(
        &mut c,
        &restricted(label, "id(n) IN $ids AND n.userId = 3", 5),
        &params(&ids),
    );
    assert!(take_vector_identity_narrowed_scans(label) > 0);
    assert_eq!(got, want);
}

#[test]
fn spellings_agree() {
    let label = "IaSpellDoc";
    let mut c = store_at(label, 600);
    let docs = doc_ids(&mut c, label);
    let ids = [docs[1], docs[40], docs[41], docs[300]];
    let want = oracle(&mut c, label, None, &ids, 3);
    let literal = format!("id(n) IN [{}, {}, {}, {}]", ids[0], ids[1], ids[2], ids[3]);
    for filter in [literal.as_str(), "id(n) IN $ids"] {
        let _ = take_vector_identity_narrowed_scans(label);
        let got = common::vector::answer(&mut c, &restricted(label, filter, 3), &params(&ids));
        assert!(take_vector_identity_narrowed_scans(label) > 0, "{filter}");
        assert_eq!(got, want, "{filter}");
    }
    // The entity-set form: `n IN $nodes`.
    let mut p = params(&ids);
    let entities = c
        .query_with_params(
            &format!("MATCH (n:{label}) WHERE id(n) IN $ids RETURN n"),
            p.clone(),
        )
        .unwrap()
        .rows
        .into_iter()
        .map(|row| row[0].clone())
        .collect::<Vec<_>>();
    p.insert("nodes".into(), Value::List(entities.into()));
    let _ = take_vector_identity_narrowed_scans(label);
    let got = common::vector::answer(&mut c, &restricted(label, "n IN $nodes", 3), &p);
    assert!(take_vector_identity_narrowed_scans(label) > 0);
    assert_eq!(got, want);
}

/// A view with uncommitted writes sees them through the probe: a node
/// created in the transaction is a member, a deleted one is not.
#[test]
fn pending_writes_are_visible_to_the_probe() {
    let label = "IaPendingDoc";
    let mut c = store_at(label, 600);
    let docs = doc_ids(&mut c, label);
    c.begin().unwrap();
    common::rows::run(
        &mut c,
        &format!(
            "MATCH (n:{label}) WHERE id(n) = {} DETACH DELETE n",
            docs[10]
        ),
    );
    let created = common::rows::run(
        &mut c,
        &format!(
            "CREATE (n:{label} {{userId: 1, emb: vector([1.0, 0.5, 0.0, 0.25, 0.75, 0.2, \
             0.6, 0.4], 8, FLOAT32)}}) RETURN id(n) AS id"
        ),
    );
    let Value::Int(new_id) = created.rows[0][0] else {
        panic!("an id is an int")
    };
    let ids = [docs[3], docs[10], new_id];
    let want = oracle(&mut c, label, None, &ids, 5);
    assert_eq!(want.len(), 2);
    let _ = take_vector_identity_narrowed_scans(label);
    let got = common::vector::answer(
        &mut c,
        &restricted(label, "id(n) IN $ids", 5),
        &params(&ids),
    );
    assert!(take_vector_identity_narrowed_scans(label) > 0);
    assert_eq!(got, want);
    c.rollback().unwrap();
}
