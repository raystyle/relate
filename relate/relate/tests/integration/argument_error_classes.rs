//! The argument-value and procedure rejections carry the error *class* live
//! Neo4j 2026.10.1 reports for the same statement. The decision and the
//! probe table live in ADR-0565; this file only pins the classes per site.

use crate::common;

use common::fixtures::connection;
use common::rows::{
    assert_ce_rejection, assert_ce_rejection_with_params, error_class, error_class_literal, run,
};
use common::values::{floats, params};
use relate::Value;

/// The vector argument family: an empty or zero vector, a null or NaN
/// coordinate, a dimension mismatch and an out-of-bound `vector()`
/// dimension are the `ArgumentError` class (22N38); a wrong-typed
/// argument keeps the `TypeError` class.
#[test]
fn vector_argument_rejections_are_argument_errors() {
    let mut conn = connection();
    for statement in [
        // empty list
        "RETURN vector.similarity.cosine([], []) AS r",
        "RETURN vector.similarity.euclidean([], []) AS r",
        // zero vector (cosine only)
        "RETURN vector.similarity.cosine([0.0, 0.0], [0.5, 0.5]) AS r",
        // null coordinate
        "RETURN vector.similarity.cosine([0.5, 0.5], [0.5, null]) AS r",
        "RETURN vector.similarity.euclidean([0.5, 0.5], [0.5, null]) AS r",
        // dimension mismatch
        "RETURN vector.similarity.cosine([1.0, 2.0], [1.0, 2.0, 3.0]) AS r",
        "RETURN vector.similarity.euclidean([1.0, 2.0], [1.0, 2.0, 3.0]) AS r",
        "RETURN vector_distance(vector([1, 2, 3], 3, FLOAT32), vector([1, 2], 2, FLOAT32), \
         EUCLIDEAN) AS d",
    ] {
        assert_eq!(
            error_class_literal(&mut conn, statement),
            "ArgumentError",
            "{statement}"
        );
    }
    // A NaN coordinate rides a parameter (a NaN literal is not Cypher).
    assert_eq!(
        error_class(
            &mut conn,
            "RETURN vector.similarity.cosine([1.0, 2.0], [1.0, $nan]) AS r",
            params(&[("nan", Value::Float(f64::NAN))])
        ),
        "ArgumentError"
    );
    // The `vector()` dimension bound (1 to 4096) is a value fault; an
    // in-bound dimension that disagrees with the coordinate count is not.
    for dim in [-1, 0, 4097] {
        assert_eq!(
            error_class(
                &mut conn,
                "RETURN vector([1.0, 2.0, 3.0, 4.0], $dim, FLOAT32) AS v",
                params(&[("dim", Value::Int(dim))])
            ),
            "ArgumentError",
            "dimension {dim}"
        );
    }
    assert_eq!(
        error_class(
            &mut conn,
            "RETURN vector([1.0, 2.0, 3.0], $dim, FLOAT32) AS v",
            params(&[("dim", Value::Int(4))])
        ),
        "TypeError"
    );
}

/// A wrong-typed similarity argument at run time stays the `TypeError`
/// class (a node's string property is the corpus's shape).
#[test]
fn wrong_typed_similarity_argument_is_a_type_error() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:X {name: 'valid', vec: [1, 1]}), (:X {name: 'string', vec: 'nope'})",
    );
    assert_eq!(
        error_class_literal(
            &mut conn,
            "MATCH (n:X) WHERE vector.similarity.cosine([0.5, 0.5], n.vec) < 0.5 RETURN n"
        ),
        "TypeError"
    );
}

/// `trim()`'s single-character rule, `round()`'s precision/mode checks and
/// the `replace()` limit are the `ArgumentError` class.
#[test]
fn function_argument_rejections_are_argument_errors() {
    let mut conn = connection();
    for statement in [
        "RETURN trim(BOTH 'xyx' FROM 'HELLO') AS r",
        "RETURN trim(BOTH '' FROM 'HELLO') AS r",
        "RETURN trim(BOTH '✂️' FROM 'HELLO') AS r",
        "RETURN round(1.49, -1) AS r",
        "RETURN round(1.49, 2147483648) AS r",
        "RETURN round(1.0/0.0, 1, 'BOGUS') AS r",
        "RETURN round(1.49, 1, 'MY_OWN_MODE') AS r",
    ] {
        assert_eq!(
            error_class_literal(&mut conn, statement),
            "ArgumentError",
            "{statement}"
        );
    }
    assert_eq!(
        error_class(
            &mut conn,
            "RETURN replace('hi:hi', ':', ',', $limit) AS r",
            params(&[("limit", Value::Int(-1))])
        ),
        "ArgumentError"
    );
}

/// The `CALL … IN [CONCURRENT] TRANSACTIONS` batch-size value rejections:
/// an integer outside the positive range and a FLOAT — whole or not,
/// both spellings — are the `ArgumentError` class (live's 22N03 reads
/// "Expected 'value' to be of type INTEGER and in the range 1 to
/// 9223372036854775807 but found 1.0", the same rejection as -1,
/// REL8-2179), while a wrong-typed value keeps the `TypeError` class.
#[test]
fn batch_size_value_rejections_are_argument_errors() {
    let mut conn = connection();
    // One statement scaffold, one value-class matrix: every value class
    // is pinned for both spellings.
    let query = |modifier: &str| {
        format!("UNWIND [1, 2] AS x CALL {{ WITH x RETURN x AS y }} {modifier} RETURN y")
    };
    for spelling in ["IN TRANSACTIONS", "IN CONCURRENT TRANSACTIONS"] {
        for (value, class) in [
            (Value::Int(0), "ArgumentError"),
            (Value::Float(1.0), "ArgumentError"),
            (Value::Float(2.5), "ArgumentError"),
            (Value::String("two".into()), "TypeError"),
        ] {
            assert_eq!(
                error_class(
                    &mut conn,
                    &query(&format!("{spelling} OF $batchSize ROWS")),
                    params(&[("batchSize", value.clone())])
                ),
                class,
                "spelling {spelling}, value {value:?}"
            );
        }
    }
    // The FLOAT literal is the plan-time syntax rejection: it never
    // reaches the runtime coercion, so it is not this class.
    assert_eq!(
        error_class_literal(&mut conn, &query("IN TRANSACTIONS OF 1.0 ROWS")),
        "SyntaxError"
    );
}

/// `toInteger()`'s out-of-range string is live's CypherTypeException —
/// 22003 under the `TypeError` class — unlike the integer-argument range
/// sites.
#[test]
fn to_integer_out_of_range_is_a_type_error() {
    let mut conn = connection();
    assert_eq!(
        error_class_literal(&mut conn, "RETURN toInteger('10508455564958384115') AS r"),
        "TypeError"
    );
}

/// A call to an unregistered procedure is the `ProcedureError` class.
#[test]
fn unknown_procedure_is_a_procedure_error() {
    let mut conn = connection();
    assert_eq!(
        error_class_literal(
            &mut conn,
            "CALL db.index.vector.createNodeIndex('x', 'Y', 'z', 10, 'cosine')"
        ),
        "ProcedureError"
    );
}

const COSINE_NORM_ERROR: &str =
    "vector must have a positive, finite L2 norm and finite coordinates";

/// Cosine vector index searches reject a zero query vector (L2 norm 0),
/// non-finite coordinates, and non-finite L2 norms with `ArgumentError`,
/// across both `SEARCH` (direct, pre-bound, deferred, `OPTIONAL`, node and
/// relationship, empty index, binary-quantized companion) and
/// `db.index.vector.queryNodes`/`queryRelationships`.
#[test]
fn vector_search_cosine_zero_and_non_finite_rejections_are_argument_errors() {
    let mut conn = connection();
    for ddl in [
        "CREATE VECTOR INDEX doc_cos FOR (n:Doc) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
        "CREATE VECTOR INDEX empty_cos FOR (n:EmptyDoc) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
        "CREATE VECTOR INDEX bin_cos FOR (n:BinDoc) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine', \
         `vector.quantization.type`: 'BINARY'}}",
        "CREATE VECTOR INDEX rel_cos FOR ()-[r:SIM]->() ON (r.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
    ] {
        run(&mut conn, ddl);
    }
    run(
        &mut conn,
        "CREATE (:Doc {id: 1, emb: vector([1.0, 0.0, 0.0], 3, FLOAT32)}), \
         (:BinDoc {id: 1, emb: vector([1.0, 0.0, 0.0], 3, FLOAT32)}), \
         (:ZeroSeed {emb: vector([0.0, 0.0, 0.0], 3, FLOAT32)}), \
         (:A)-[:SIM {id: 1, emb: vector([1.0, 0.0, 0.0], 3, FLOAT32)}]->(:B)",
    );

    for statement in [
        // Direct SEARCH: VECTOR and list literals, node and relationship, empty and binary indexes.
        "CYPHER 25 MATCH (n:Doc) \
         SEARCH n IN (VECTOR INDEX doc_cos FOR vector([0.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH (n:Doc) \
         SEARCH n IN (VECTOR INDEX doc_cos FOR [0.0, 0.0, 0.0] LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH (n:EmptyDoc) \
         SEARCH n IN (VECTOR INDEX empty_cos FOR vector([0.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH (n:BinDoc) \
         SEARCH n IN (VECTOR INDEX bin_cos FOR vector([0.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH ()-[r:SIM]->() \
         SEARCH r IN (VECTOR INDEX rel_cos FOR vector([0.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN r.id, s",
        // OPTIONAL, pre-bound, and deferred shapes.
        "CYPHER 25 OPTIONAL MATCH (n:Doc) \
         SEARCH n IN (VECTOR INDEX doc_cos FOR [0.0, 0.0, 0.0] LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH (n:Doc) WITH n MATCH (n) \
         SEARCH n IN (VECTOR INDEX doc_cos FOR [0.0, 0.0, 0.0] LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH (seed:ZeroSeed), (n:Doc) \
         SEARCH n IN (VECTOR INDEX doc_cos FOR seed.emb LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        // Legacy vector query procedures (nodes and relationships, list and VECTOR).
        "CALL db.index.vector.queryNodes('doc_cos', 5, [0.0, 0.0, 0.0]) \
         YIELD node, score RETURN node.id, score",
        "CALL db.index.vector.queryNodes('doc_cos', 5, vector([0.0, 0.0, 0.0], 3, FLOAT32)) \
         YIELD node, score RETURN node.id, score",
        "CALL db.index.vector.queryRelationships('rel_cos', 5, [0.0, 0.0, 0.0]) \
         YIELD relationship, score RETURN relationship.id, score",
    ] {
        assert_ce_rejection(&mut conn, statement, COSINE_NORM_ERROR, "ArgumentError");
    }

    // Parameterized zero, underflow, overflow, and non-finite coordinates on cosine.
    for coords in [
        [0.0, 0.0, 0.0],
        [1e-200, 0.0, 0.0],
        [1e200, 0.0, 0.0],
        [f64::NAN, 1.0, 0.0],
        [f64::INFINITY, 1.0, 0.0],
        [f64::NEG_INFINITY, 1.0, 0.0],
    ] {
        let query = floats(&coords);
        for statement in [
            "CYPHER 25 MATCH (n:Doc) \
             SEARCH n IN (VECTOR INDEX doc_cos FOR $q LIMIT 5) SCORE AS s RETURN n.id, s",
            "CALL db.index.vector.queryNodes('doc_cos', 5, $q) \
             YIELD node, score RETURN node.id, score",
        ] {
            assert_ce_rejection_with_params(
                &mut conn,
                statement,
                params(&[("q", query.clone())]),
                COSINE_NORM_ERROR,
                "ArgumentError",
            );
        }
    }

    // Non-numeric coordinate stays TypeError (not ArgumentError).
    assert_eq!(
        error_class_literal(
            &mut conn,
            "CYPHER 25 MATCH (n:Doc) \
             SEARCH n IN (VECTOR INDEX doc_cos FOR ['a', 1.0, 0.0] LIMIT 5) SCORE AS s RETURN n.id"
        ),
        "TypeError"
    );

    // Control: cosine non-zero vector succeeds.
    let cos_ok = run(
        &mut conn,
        "CYPHER 25 MATCH (n:Doc) \
         SEARCH n IN (VECTOR INDEX doc_cos FOR vector([1.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN n.id, s",
    );
    assert_eq!(cos_ok.rows.len(), 1);
    assert_eq!(cos_ok.rows[0][0], Value::Int(1));
    assert_eq!(cos_ok.rows[0][1], Value::Float(1.0));
}

/// A `COMBINE` search rejects a zero cosine query vector in any branch with `ArgumentError`.
#[test]
fn vector_search_combine_cosine_zero_is_an_argument_error() {
    let mut hybrid = common::fixtures::gated_connection(&[relate::PreviewFeature::HybridSearch]);
    run(
        &mut hybrid,
        "CREATE VECTOR INDEX doc_cos FOR (n:Doc) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
    );
    let statement = "MATCH (n:Doc) \
         SEARCH n IN (COMBINE ( \
           VECTOR INDEX doc_cos FOR [0.0, 0.0, 0.0] LIMIT 5, \
           VECTOR INDEX doc_cos FOR [1.0, 0.0, 0.0] LIMIT 5 \
         ) USING WRRF LIMIT 5) \
         SCORE AS s RETURN n.id, s";
    assert_ce_rejection(&mut hybrid, statement, COSINE_NORM_ERROR, "ArgumentError");
}

/// Euclidean vector index searches continue accepting a zero query vector
/// while rejecting non-finite coordinates with `ArgumentError`.
#[test]
fn vector_search_euclidean_accepts_zero_and_rejects_non_finite() {
    let mut conn = connection();
    for ddl in [
        "CREATE VECTOR INDEX doc_euc FOR (n:EucDoc) ON (n.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'euclidean'}}",
        "CREATE VECTOR INDEX rel_euc FOR ()-[r:EUC_SIM]->() ON (r.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'euclidean'}}",
    ] {
        run(&mut conn, ddl);
    }
    run(
        &mut conn,
        "CREATE (:EucDoc {id: 1, emb: vector([1.0, 0.0, 0.0], 3, FLOAT32)}), \
         (:A)-[:EUC_SIM {id: 1, emb: vector([1.0, 0.0, 0.0], 3, FLOAT32)}]->(:B)",
    );

    for (label, coords) in [
        ("nan", [f64::NAN, 1.0, 0.0]),
        ("pos_inf", [f64::INFINITY, 1.0, 0.0]),
    ] {
        assert_eq!(
            error_class(
                &mut conn,
                "CYPHER 25 MATCH (n:EucDoc) \
                 SEARCH n IN (VECTOR INDEX doc_euc FOR $q LIMIT 5) SCORE AS s RETURN n.id, s",
                params(&[("q", floats(&coords))]),
            ),
            "ArgumentError",
            "euclidean {label}"
        );
    }

    for statement in [
        "CYPHER 25 MATCH (n:EucDoc) \
         SEARCH n IN (VECTOR INDEX doc_euc FOR vector([0.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH (n:EucDoc) \
         SEARCH n IN (VECTOR INDEX doc_euc FOR [0.0, 0.0, 0.0] LIMIT 5) \
         SCORE AS s RETURN n.id, s",
        "CYPHER 25 MATCH ()-[r:EUC_SIM]->() \
         SEARCH r IN (VECTOR INDEX rel_euc FOR vector([0.0, 0.0, 0.0], 3, FLOAT32) LIMIT 5) \
         SCORE AS s RETURN r.id, s",
        "CALL db.index.vector.queryNodes('doc_euc', 5, [0.0, 0.0, 0.0]) \
         YIELD node, score RETURN node.id, score",
        "CALL db.index.vector.queryRelationships('rel_euc', 5, [0.0, 0.0, 0.0]) \
         YIELD relationship, score RETURN relationship.id, score",
    ] {
        let res = run(&mut conn, statement);
        assert_eq!(res.rows.len(), 1, "{statement}");
        assert_eq!(res.rows[0][0], Value::Int(1), "{statement}");
        assert_eq!(res.rows[0][1], Value::Float(0.5), "{statement}");
    }
}

/// A finite FLOAT64 query coordinate beyond the FLOAT32 range is non-finite
/// in the index's search representation: `SEARCH` and the vector query
/// procedures reject it with `ArgumentError` on cosine and euclidean
/// indexes, for positive and negative overflow, while a coordinate inside the
/// range still searches.
#[test]
fn vector_search_rejects_query_coordinates_beyond_float32_range() {
    let mut conn = connection();
    for ddl in [
        "CREATE VECTOR INDEX doc_euc FOR (n:Doc) ON (n.emb2) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'euclidean'}}",
        "CREATE VECTOR INDEX doc_cos FOR (n:Doc) ON (n.emb3) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'cosine'}}",
        "CREATE VECTOR INDEX rel_euc FOR ()-[r:SIM]->() ON (r.emb) \
         OPTIONS {indexConfig: {`vector.dimensions`: 3, \
         `vector.similarity_function`: 'euclidean'}}",
    ] {
        run(&mut conn, ddl);
    }
    run(
        &mut conn,
        "UNWIND range(1, 8) AS id \
         CREATE (:Doc {id: id, emb2: vector([toFloat(id), 1.0, 0.0], 3, FLOAT32), \
         emb3: vector([toFloat(id), 1.0, 0.0], 3, FLOAT32)})",
    );
    run(
        &mut conn,
        "CREATE (:A)-[:SIM {emb: vector([1.0, 1.0, 0.0], 3, FLOAT32)}]->(:B)",
    );

    for (index, message) in [
        ("doc_euc", "vector coordinates must be finite numbers"),
        ("doc_cos", COSINE_NORM_ERROR),
    ] {
        for coord in ["1.0E10 ^ 8.7", "-(1.0E10 ^ 8.7)", "1.0E39"] {
            for statement in [
                format!(
                    "CYPHER 25 MATCH (n:Doc) SEARCH n IN (VECTOR INDEX {index} \
                     FOR vector([1.0, 2, {coord}], 3, FLOAT64) LIMIT 8) \
                     SCORE AS s RETURN count(*) AS c"
                ),
                format!(
                    "CYPHER 25 MATCH (n:Doc) SEARCH n IN (VECTOR INDEX {index} \
                     FOR [1.0, 2, {coord}] LIMIT 8) SCORE AS s RETURN count(*) AS c"
                ),
                format!(
                    "CALL db.index.vector.queryNodes('{index}', 8, [1.0, 2, {coord}]) \
                     YIELD node RETURN count(*) AS c"
                ),
            ] {
                assert_ce_rejection(&mut conn, &statement, message, "ArgumentError");
            }
        }
        assert_ce_rejection_with_params(
            &mut conn,
            &format!(
                "CYPHER 25 MATCH (n:Doc) SEARCH n IN (VECTOR INDEX {index} FOR $q LIMIT 8) \
                 SCORE AS s RETURN count(*) AS c"
            ),
            params(&[("q", floats(&[1.0, 2.0, -1e87]))]),
            message,
            "ArgumentError",
        );
    }
    assert_ce_rejection(
        &mut conn,
        "CALL db.index.vector.queryRelationships('rel_euc', 8, [1.0, 2, 1.0E10 ^ 8.7]) \
         YIELD relationship RETURN count(*) AS c",
        "vector coordinates must be finite numbers",
        "ArgumentError",
    );

    for index in ["doc_euc", "doc_cos"] {
        let res = run(
            &mut conn,
            &format!(
                "CYPHER 25 MATCH (n:Doc) SEARCH n IN (VECTOR INDEX {index} \
                 FOR vector([1.0, 2, 1.0E10], 3, FLOAT64) LIMIT 8) \
                 SCORE AS s RETURN count(*) AS c"
            ),
        );
        assert_eq!(res.rows, vec![vec![Value::Int(8)]], "{index}");
    }
}
