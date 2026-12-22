//! REL8-3511: a vector search whose query vector has the wrong dimension
//! for an index with a defined dimension names the index, its configured
//! dimension and the query's dimension — on every path that resolves a
//! vector index (standalone `SEARCH`, the procedure, the
//! default-quantization companion-eligible index; the `COMBINE` source is
//! pinned in `hybrid_search.rs`, behind its preview gate).

use crate::common;

use relate::Connection;

fn store() -> Connection {
    let mut c = common::fixtures::connection();
    for ddl in [
        "CREATE VECTOR INDEX emb FOR (n:Doc) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 4, `vector.similarity_function`: 'cosine'}}",
        "CREATE VECTOR INDEX rel_emb FOR ()-[r:SIM]-() ON (r.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 4, `vector.similarity_function`: 'euclidean'}}",
        "CREATE (:Doc {emb: [1.0, 0.0, 0.0, 0.0]})",
    ] {
        c.query(ddl).unwrap();
    }
    c
}

fn assert_names(err: String, index: &str, configured: usize, query: usize) {
    let want = format!(
        "type error: Vector index '{index}' has a configured dimensionality of {configured}, \
         but the provided vector has dimension {query}."
    );
    assert_eq!(err, want);
}

#[test]
fn standalone_search_names_index_and_both_dimensions() {
    let mut c = store();
    let node = common::rows::err_text(c.query(
        "MATCH (n:Doc) SEARCH n IN (VECTOR INDEX emb FOR [1.0, 2.0, 3.0] LIMIT 2) \
         SCORE AS s RETURN count(*) AS c",
    ));
    assert_names(node, "emb", 4, 3);
    let rel = common::rows::err_text(c.query(
        "MATCH ()-[r:SIM]->() SEARCH r IN (VECTOR INDEX rel_emb FOR [1.0, 2.0] LIMIT 2) \
         SCORE AS s RETURN count(*) AS c",
    ));
    assert_names(rel, "rel_emb", 4, 2);
}

#[test]
fn companion_eligible_default_index_names_index_and_both_dimensions() {
    let mut c = store();
    let err = common::rows::err_text(c.query(
        "MATCH (n:Doc) SEARCH n IN (VECTOR INDEX emb FOR [1.0, 2.0, 3.0, 4.0, 5.0] LIMIT 2) \
         SCORE AS s RETURN count(*) AS c",
    ));
    assert_names(err, "emb", 4, 5);
}

#[test]
fn procedure_names_index_and_both_dimensions() {
    let mut c = store();
    let err = common::rows::err_text(c.query(
        "CALL db.index.vector.queryNodes('emb', 2, [1.0, 2.0, 3.0]) YIELD node RETURN node",
    ));
    assert_names(err, "emb", 4, 3);
}

#[test]
fn matching_dimension_is_unchanged() {
    let mut c = store();
    let res = c
        .query(
            "MATCH (n:Doc) SEARCH n IN (VECTOR INDEX emb FOR [1.0, 0.0, 0.0, 0.0] LIMIT 2) \
             SCORE AS s RETURN count(*) AS c",
        )
        .unwrap();
    assert_eq!(res.rows.len(), 1);
}

#[test]
fn index_without_a_defined_dimension_is_unaffected() {
    let mut c = common::fixtures::connection();
    c.query(
        "CREATE VECTOR INDEX free FOR (n:Free) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.similarity_function`: 'cosine'}}",
    )
    .unwrap();
    c.query("CREATE (:Free {emb: [1.0, 0.0, 0.0]})").unwrap();
    let res = c
        .query(
            "MATCH (n:Free) SEARCH n IN (VECTOR INDEX free FOR [1.0, 0.0] LIMIT 2) \
             SCORE AS s RETURN count(*) AS c",
        )
        .unwrap();
    // No configured dimension, so no mismatch error; the 2-d query finds
    // no 3-d candidate.
    assert_eq!(res.rows.len(), 1);
    assert_eq!(res.rows[0][0], relate::Value::Int(0));
}

#[test]
fn mismatch_is_the_typed_variant() {
    let mut c = store();
    let err = c
        .query("CALL db.index.vector.queryNodes('emb', 2, [1.0, 2.0, 3.0]) YIELD node RETURN node")
        .unwrap_err();
    assert!(
        matches!(
            &err,
            relate::Error::VectorDimensionMismatch { index, configured: 4, query: 3 }
                if index == "emb"
        ),
        "{err:?}"
    );
}
