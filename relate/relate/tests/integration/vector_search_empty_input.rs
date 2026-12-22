//! REL8-3176: eager validation of row-invariant vector `SEARCH` query vectors
//! on empty upstream input, `LIMIT 0`, and `OPTIONAL MATCH`.

use crate::common;

use relate::{Connection, Value};

const EMPTY_DOC: &str = "WITH 1 AS x WHERE false MATCH (n:Doc)";
const WRONG_DIM_VEC: &str = "vector([1.0, 2.0], 2, FLOAT32)";
const VALID_DIM_VEC: &str = "vector([1.0, 2.0, 3.0], 3, FLOAT32)";

/// A vector-search target index and its bound pattern variable.
#[derive(Clone, Copy)]
enum Target {
    Doc,
    Rel,
}

impl Target {
    fn search_count(self, prefix: &str, for_expr: &str, limit: usize) -> String {
        let (var, index) = match self {
            Target::Doc => ("n", "doc_euc"),
            Target::Rel => ("r", "rel_euc"),
        };
        format!(
            "{prefix} SEARCH {var} IN (VECTOR INDEX {index} FOR {for_expr} LIMIT {limit}) \
             SCORE AS s RETURN count(*) AS c"
        )
    }
}

fn doc_search(prefix: &str, for_expr: &str) -> String {
    Target::Doc.search_count(prefix, for_expr, 3)
}

fn doc_search_limit_zero(prefix: &str, for_expr: &str) -> String {
    Target::Doc.search_count(prefix, for_expr, 0)
}

fn rel_search(for_expr: &str) -> String {
    Target::Rel.search_count("WITH 1 AS x WHERE false MATCH ()-[r:SIM]->()", for_expr, 3)
}

/// Store with a 3D euclidean node vector index (`doc_euc`), a 3D euclidean
/// relationship vector index (`rel_euc`), and 8 `:Doc` nodes carrying 3D
/// embeddings.
fn dim_3_store() -> Connection {
    let mut c = common::fixtures::connection();
    c.query(
        "CREATE VECTOR INDEX doc_euc FOR (n:Doc) ON (n.emb2) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, `vector.similarity_function`: 'euclidean'}}",
    )
    .unwrap();
    c.query(
        "CREATE VECTOR INDEX rel_euc FOR ()-[r:SIM]-() ON (r.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, `vector.similarity_function`: 'euclidean'}}",
    )
    .unwrap();
    c.query(
        "UNWIND range(1, 8) AS i \
         CREATE (:Doc {id: i, emb2: [toFloat(i), 1.0, 2.0]})",
    )
    .unwrap();
    c
}

/// A wrong-dimension constant or parameter query vector in `SEARCH` raises the
/// exact same dimension-mismatch type error on empty upstream
/// input (as well as `OPTIONAL MATCH` and `LIMIT 0`, across node and
/// relationship indexes) as on non-empty input.
#[test]
fn wrong_dimension_vector_search_rejects_on_empty_input() {
    let mut c = dim_3_store();
    let control = common::rows::err_text(c.query(&doc_search("MATCH (n:Doc)", WRONG_DIM_VEC)));
    assert!(
        control.contains("configured dimensionality"),
        "control must report the dimension mismatch: {control}"
    );

    for (label, query) in [
        (
            "empty input with vector() literal",
            doc_search(EMPTY_DOC, WRONG_DIM_VEC),
        ),
        (
            "empty input with list literal",
            doc_search(EMPTY_DOC, "[1.0, 2.0]"),
        ),
        (
            "UNWIND [] with list literal",
            doc_search("UNWIND [] AS x MATCH (n:Doc)", "[1.0, 2.0]"),
        ),
        (
            "empty input with OPTIONAL MATCH",
            doc_search(
                "WITH 1 AS x WHERE false OPTIONAL MATCH (n:Doc)",
                WRONG_DIM_VEC,
            ),
        ),
        (
            "empty input with LIMIT 0",
            doc_search_limit_zero(EMPTY_DOC, WRONG_DIM_VEC),
        ),
        (
            "non-empty input with LIMIT 0",
            doc_search_limit_zero("MATCH (n:Doc)", WRONG_DIM_VEC),
        ),
        (
            "pre-bound null row",
            doc_search("OPTIONAL MATCH (n:Missing) MATCH (n)", WRONG_DIM_VEC),
        ),
        (
            "empty input on relationship vector index",
            rel_search(WRONG_DIM_VEC),
        ),
    ] {
        let err = common::rows::err_text(c.query(&query));
        // The message names the searched index: the relationship index
        // differs from the node-index control only by that name.
        let expected = if query.contains("rel_euc") {
            control.replace("'doc_euc'", "'rel_euc'")
        } else {
            control.clone()
        };
        assert_eq!(err, expected, "{label}");
    }

    let wrong_vec = common::values::floats(&[1.0, 2.0]);
    for (label, for_expr) in [
        ("empty input with wrong $param", "$q"),
        ("empty input with vector($q, ...)", "vector($q, 2, FLOAT32)"),
    ] {
        let query = doc_search(EMPTY_DOC, for_expr);
        let err = common::rows::err_text(
            c.query_with_params(&query, common::values::params(&[("q", wrong_vec.clone())])),
        );
        assert_eq!(err, control, "{label}");
    }
}

/// On empty upstream input, valid-dimension query vectors (literal and
/// `$param`), `null` query vectors, and row-dependent `FOR` expressions
/// succeed and return `c = 0`.
#[test]
fn valid_null_and_row_dependent_vector_search_returns_zero_on_empty_input() {
    let mut c = dim_3_store();
    for (label, query) in [
        (
            "valid dimension on empty input",
            doc_search(EMPTY_DOC, VALID_DIM_VEC),
        ),
        (
            "valid dimension with LIMIT 0 on empty input",
            doc_search_limit_zero(EMPTY_DOC, VALID_DIM_VEC),
        ),
        (
            "literal null query vector on empty input",
            doc_search(EMPTY_DOC, "null"),
        ),
        (
            "row-dependent query vector on empty input",
            doc_search("MATCH (m:Missing) MATCH (n:Doc)", "m.emb2"),
        ),
        (
            "row-dependent WITH behind WHERE false",
            doc_search(
                "WITH vector([1.0, 2.0], 2, FLOAT32) AS q WHERE false MATCH (n:Doc)",
                "q",
            ),
        ),
        (
            "deferred sibling pattern variable on empty input",
            doc_search(
                "WITH 1 AS x WHERE false MATCH (seed:Doc), (n:Doc)",
                "seed.emb2",
            ),
        ),
        (
            "valid dimension on relationship index with empty input",
            rel_search("[1.0, 2.0, 3.0]"),
        ),
    ] {
        let result = c.query(&query).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!(result.rows, vec![vec![Value::Int(0)]], "{label}");
    }

    let param_query = doc_search(EMPTY_DOC, "$q");
    for (label, value) in [
        ("valid $param", common::values::floats(&[1.0, 2.0, 3.0])),
        ("null $param", Value::Null),
    ] {
        let result = c
            .query_with_params(&param_query, common::values::params(&[("q", value)]))
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!(result.rows, vec![vec![Value::Int(0)]], "{label}");
    }
}
